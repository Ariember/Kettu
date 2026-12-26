//! The small read-only workbench in Theme Home. Every swatch and preview
//! surface resolves against the inspected mode, never the selected app theme.
mod scenes;
use super::*;
use crate::settings::controls::segmented_small;
use gpui::{Hsla, Pixels, relative};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Screen {
    Image,
    #[default]
    Session,
    Files,
    Settings,
}

struct Stage<'a> {
    t: Theme,
    package: &'a Package,
    variant: &'a wire::Variant,
    screen: Screen,
    code_features: gpui::FontFeatures,
    background_motion: bool,
}

pub(super) fn edit_dark(t: Theme, state: &NativeThemes, entry: &Entry) -> bool {
    entry
        .pinned
        .as_deref()
        .map_or(state.manager.edit_dark.unwrap_or(t.dark), |mode| {
            mode == "dark"
        })
}

pub(super) fn render(
    t: Theme,
    settings: &Settings,
    entry: &Entry,
    cx: &mut Context<Workbench>,
) -> Div {
    let state = &settings.appearance.themes;
    let dark = edit_dark(t, state, entry);
    let package = state
        .manager
        .preview
        .as_ref()
        .filter(|p| p.manifest.chosen == entry.id);
    let cover = package.and_then(|p| p.art.covers[usize::from(dark)].clone());
    let has_cover = cover.is_some();
    let screen = match state.manager.screen {
        Screen::Image if !has_cover => Screen::Session,
        other => other,
    };
    let mut labels = Vec::with_capacity(4);
    if has_cover {
        labels.push((
            Screen::Image,
            t.setting("marketplace:themes.preview.screens.image"),
        ));
    }
    labels.extend([
        (
            Screen::Session,
            t.setting("marketplace:themes.preview.screens.session"),
        ),
        (
            Screen::Files,
            t.setting("marketplace:themes.preview.screens.files"),
        ),
        (
            Screen::Settings,
            t.setting("marketplace:themes.preview.screens.settings"),
        ),
    ]);
    let modes = if entry.pinned.is_some() {
        let label = if dark {
            t.setting("marketplace:themes.modeOnly.dark")
        } else {
            t.setting("marketplace:themes.modeOnly.light")
        };
        let mode = if dark {
            t.setting("appearance.colorMode.dark")
        } else {
            t.setting("appearance.colorMode.light")
        };
        let hint = t
            .setting("marketplace:themes.tweaks.modeLockedHint")
            .replace("{{mode}}", mode);
        row().child(
            row()
                .id("theme-pinned")
                .gap(px(5.))
                .child(icon("SquareLock02Icon", 13., t.c("shell-muted")))
                .child(note(t, label))
                .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx)),
        )
    } else {
        segmented_small(
            t,
            "theme-mode",
            dark,
            &[
                (false, t.setting("appearance.colorMode.light")),
                (true, t.setting("appearance.colorMode.dark")),
            ],
            cx,
            |this, target, _, cx| {
                let manager = &mut this.settings.appearance.themes.manager;
                manager.edit_dark = Some(target);
                manager.custom_inline = false;
                cx.notify();
            },
        )
    };
    let controls = row()
        .min_w_0()
        .flex_wrap()
        .gap(px(8.))
        .child(segmented_small(
            t,
            "theme-screen",
            screen,
            &labels,
            cx,
            |this, target, _, cx| {
                this.settings.appearance.themes.manager.screen = target;
                cx.notify();
            },
        ))
        .child(modes);
    let header = row()
        .w_full()
        .flex_wrap()
        .gap(px(8.))
        .justify_between()
        .child(
            note(t, t.setting("marketplace:themes.tweaks.livePreview"))
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(controls);
    let mut panel = col().w_full().min_w_0().gap(px(10.)).child(header);
    if let Some(package) = package {
        let variant = package.variant(dark);
        let preview_theme = Theme {
            dark,
            reduce_motion: t.reduce_motion || variant.reduce_motion,
            ..t
        };
        let stage = Stage {
            t: preview_theme,
            package,
            variant,
            screen,
            code_features: settings.code_font_features(),
            background_motion: settings.background_motion,
        };
        if screen == Screen::Image
            && let Some(image) = cover
        {
            panel = panel.child(paint::always_protected(|| {
                render_cover(preview_theme, &image, stage.metric("radius-card", 12.))
            }));
        } else {
            panel = panel.child(paint::always_protected(|| stage.render()));
        }
        let other_count = if entry.pinned.is_none() {
            package.variant(!dark).contrast_count
        } else {
            0
        };
        if variant.contrast_count > 0 || other_count > 0 {
            panel = panel.child(paint::always_protected(|| {
                stage.contrast(t, state, other_count, cx)
            }));
        }
    }
    panel
}

fn render_cover(t: Theme, image: &Arc<gpui::RenderImage>, radius: f32) -> Div {
    div()
        .w_full()
        .min_h(px(220.))
        .max_h(px(340.))
        .rounded(px(radius))
        .overflow_hidden()
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-subtle"))
        .flex()
        .items_center()
        .justify_center()
        .child(
            gpui::img(image.clone())
                .w_full()
                .max_h(px(340.))
                .object_fit(gpui::ObjectFit::Contain),
        )
}

pub(super) fn darken(
    t: Theme,
    state: &NativeThemes,
    owner: &str,
    dark: bool,
    target: Option<&str>,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let id = if target.is_some() {
        "theme-darken-region"
    } else {
        "theme-darken-all"
    };
    let mode = if dark { "dark" } else { "light" };
    let mut command =
        json!({"action":"themeEdit","field":"darken","value":null,"id":owner,"mode":mode});
    if let Some(region) = target {
        command["region"] = json!(region);
    }
    secondary(
        t,
        action(
            t,
            id,
            t.setting("marketplace:themes.tweaks.darkenOverlay"),
            state.locked(),
            cx,
            move |this, cx| this.send_theme_action(command.clone(), cx),
        ),
    )
}

impl Stage<'_> {
    fn contrast(
        &self,
        t: Theme,
        state: &NativeThemes,
        other: usize,
        cx: &mut Context<Workbench>,
    ) -> Div {
        let issues = &self.variant.contrast;
        let count = self.variant.contrast_count;
        let mode = |dark| {
            if dark {
                t.setting("appearance.colorMode.dark")
            } else {
                t.setting("appearance.colorMode.light")
            }
        };
        let summary = |dark, n: usize| {
            t.setting("marketplace:themes.contrastCountMode")
                .replace("{{mode}}", mode(dark))
                .replace("{{count}}", &n.to_string())
        };
        let (tint, surface, border, mark, title) = if count > 0 {
            let warning = t.c("warning");
            (
                warning,
                t.c("warning-tint"),
                warning.opacity(0.42),
                "Alert02Icon",
                summary(self.t.dark, count),
            )
        } else {
            (
                t.c("shell-muted"),
                t.c("bg-subtle"),
                t.c("border-subtle"),
                "Tick02Icon",
                t.setting("marketplace:themes.tweaks.contrastOk").to_owned(),
            )
        };
        let mut header = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(8.))
            .child(
                row()
                    .min_w_0()
                    .gap(px(6.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(icon(mark, 15., tint))
                    .child(title),
            );
        if !self.variant.darken.is_empty() {
            header = header.child(darken(
                t,
                state,
                &self.package.manifest.chosen,
                self.t.dark,
                None,
                cx,
            ));
        }
        let mut card = col()
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .py(px(10.))
            .px(px(12.))
            .rounded(px(10.))
            .bg(surface)
            .border(px(0.5))
            .border_color(border)
            .text_color(tint)
            .text_size(px(12.))
            .line_height(px(17.))
            .child(header);
        if count > 0 {
            let mut list = col().pl(px(18.)).gap(px(2.)).text_size(px(11.5));
            for issue in issues.iter().take(6) {
                let ratio = (issue.ratio * 100.).floor() / 100.;
                let line = t
                    .setting("appearance.theme.contrastPair")
                    .replace("{{mode}}", mode(self.t.dark))
                    .replace("{{fg}}", &issue.fg)
                    .replace("{{bg}}", &issue.bg)
                    .replace("{{ratio}}", &format!("{ratio:.2}"));
                list = list.child(format!("• {line}"));
            }
            if count > 6 {
                list = list.child(
                    t.setting("appearance.theme.contrastMore")
                        .replace("{{count}}", &(count - 6).to_string()),
                );
            }
            card = card.child(list);
        }
        if other > 0 {
            card = card.child(
                div()
                    .opacity(0.85)
                    .text_size(px(11.5))
                    .child(summary(!self.t.dark, other)),
            );
        }
        card
    }

    fn text(&self, key: &str) -> &'static str {
        self.t
            .setting(&format!("marketplace:themes.preview.mock.{key}"))
    }

    fn color(&self, key: &str) -> Hsla {
        self.variant
            .colors
            .get(key)
            .map(|v| rgba(*v).into())
            .unwrap_or_else(|| self.t.c(key))
    }

    fn tinted(&self, key: &str, fallback: &str) -> Hsla {
        self.variant
            .colors
            .get(key)
            .map(|v| rgba(*v).into())
            .unwrap_or_else(|| self.color(fallback))
    }

    fn metric(&self, key: &str, fallback: f32) -> f32 {
        self.variant
            .values
            .get(key)
            .copied()
            .filter(|v| v.is_finite() && *v >= 0.)
            .unwrap_or(fallback)
    }

    fn length(&self, key: &str, fallback: f32) -> Pixels {
        px(self.metric(key, fallback))
    }

    fn face(&self, key: &str) -> &'static str {
        self.package
            .face(key)
            .or_else(|| {
                (key == "heading")
                    .then(|| self.package.face("ui"))
                    .flatten()
            })
            .unwrap_or(if key == "code" {
                if cfg!(windows) {
                    "Consolas"
                } else if cfg!(target_os = "macos") {
                    "Menlo"
                } else {
                    "monospace"
                }
            } else {
                ".SystemUIFont"
            })
    }

    fn code_font(&self) -> gpui::Font {
        let mut face = gpui::font(self.face("code"));
        face.features = self.code_features.clone();
        face
    }

    fn background(&self, region: &str, radius: f32) -> Option<Div> {
        self.package
            .background(region, self.t, radius, self.background_motion)
    }

    fn render(&self) -> Div {
        let radius = self.metric("radius-card", 12.);
        let density = self.metric("spacing-scale", 1.);
        let main = col()
            .relative()
            .min_w_0()
            .flex_1()
            .overflow_hidden()
            .bg(self.color("bg-app").opacity(0.9))
            .children(self.background("thread", 0.))
            .child(
                col()
                    .relative()
                    .p(px(12. * density))
                    .gap(px(9. * density))
                    .flex_1()
                    .min_w_0()
                    .map(|body| match self.screen {
                        Screen::Image | Screen::Session => self.session(body),
                        Screen::Files => self.files(body),
                        Screen::Settings => self.settings(body),
                    }),
            );
        col()
            .relative()
            .rounded(px(radius))
            .overflow_hidden()
            .w_full()
            .border(self.length("border-width", 1.))
            .border_color(self.color("border-default"))
            .bg(self.color("bg-sidebar"))
            .text_color(self.color("text-primary"))
            .font_family(self.face("ui"))
            .text_size(px(11.5))
            .line_height(px(17.))
            .children(self.background("window", radius))
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex()
                    .min_h(px(252.))
                    .child(self.sidebar())
                    .child(main),
            )
    }

    fn sidebar(&self) -> Div {
        let (title, items, selected) = match self.screen {
            Screen::Image | Screen::Session => (
                self.text("sessions"),
                [
                    self.text("sessionOne"),
                    self.text("sessionTwo"),
                    self.text("sessionThree"),
                ],
                0,
            ),
            Screen::Files => (
                self.text("explorer"),
                ["src", "theme.json", "tokens.css"],
                1,
            ),
            Screen::Settings => (
                self.text("settings"),
                [
                    self.text("general"),
                    self.text("appearance"),
                    self.text("shortcuts"),
                ],
                1,
            ),
        };
        let mut list = col().relative().py(px(10.)).px(px(8.)).gap(px(5.)).child(
            div()
                .px(px(6.))
                .pb(px(4.))
                .truncate()
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(self.tinted("sidebar-group-fg", "text-tertiary"))
                .child(title),
        );
        for (i, item) in items.into_iter().enumerate() {
            let mut line = row()
                .min_w_0()
                .gap(px(6.))
                .px(px(7.))
                .py(px(5.))
                .rounded(self.length("sidebar-item-radius", 8.))
                .text_color(self.tinted("sidebar-item-fg", "text-secondary"))
                .when(i == selected, |el| {
                    el.bg(self.tinted("sidebar-item-active-bg", "bg-selected"))
                        .text_color(self.tinted("sidebar-item-active-fg", "text-primary"))
                        .font_weight(FontWeight::MEDIUM)
                });
            if self.screen == Screen::Session {
                let (token, fallback) = [
                    ("status-dot-running", "control-on"),
                    ("status-dot-done", "success"),
                    ("status-dot-waiting", "warning"),
                ][i];
                line = line.child(
                    div()
                        .flex_none()
                        .size(self.length("status-dot-size", 6.))
                        .rounded(self.length("status-dot-radius", 9999.))
                        .bg(self.tinted(token, fallback)),
                );
            } else if self.screen == Screen::Files && i < 2 {
                let slots = if i == 0 {
                    &self.variant.folders
                } else {
                    &self.variant.files
                };
                if let Some(image) = slots
                    .get(item)
                    .and_then(|id| self.package.art.icons.get(id))
                {
                    line = line.child(
                        gpui::img(image.clone())
                            .size(px(13.))
                            .flex_none()
                            .object_fit(gpui::ObjectFit::Contain),
                    );
                }
            }
            list = list.child(line.child(div().min_w_0().truncate().child(item)));
        }
        col()
            .relative()
            .w(px(132.))
            .max_w(relative(0.42))
            .flex_none()
            .overflow_hidden()
            .bg(self.color("bg-sidebar").opacity(0.88))
            .border_r(self.length("hairline", 1.))
            .border_color(self.color("border-subtle"))
            .children(self.background("sidebar", 0.))
            .child(list)
    }
}
