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

pub(super) fn render_listing_stage(
    t: Theme,
    settings: &Settings,
    listing_id: &str,
    title: &str,
    cx: &mut Context<Workbench>,
) -> Div {
    let state = &settings.appearance.themes;
    let lp = &state.manager.listing_preview;
    let same = lp.listing_id.as_deref() == Some(listing_id);
    let loading = state.request == RequestKind::ListingPreview && same && state.pending.is_some();
    let package = same
        .then_some(lp.package.as_ref())
        .flatten()
        .filter(|p| p.manifest.chosen == listing_id);

    let Some(package) = package else {
        let mut box_el = panel(t).p(px(14.)).gap(px(8.));
        if loading {
            box_el = box_el.child(note(
                t,
                t.tr("Loading live theme preview…", "正在加载主题实时预览…"),
            ));
        } else if same && let Some(err) = lp.error.as_deref() {
            let id = listing_id.to_owned();
            box_el = box_el
                .child(note(t, err.to_owned()).text_color(t.c("danger")))
                .child(secondary(
                    t,
                    action(
                        t,
                        "theme-listing-preview-retry",
                        t.tr("Retry preview", "重试预览"),
                        state.locked(),
                        cx,
                        move |this, cx| this.load_theme_listing_preview(&id, cx),
                    ),
                ));
        } else {
            let id = listing_id.to_owned();
            let prompt = if title.is_empty() {
                t.tr(
                    "Preview this theme before installing.",
                    "安装前可先预览此主题的真实效果。",
                )
                .to_owned()
            } else if t.zh {
                format!("安装前可先预览“{title}”的真实效果。")
            } else {
                format!("Preview {title} before installing.")
            };
            box_el = box_el.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(note(t, prompt))
                    .child(secondary(
                        t,
                        action(
                            t,
                            "theme-listing-preview-load",
                            t.tr("Load preview", "加载预览"),
                            state.locked(),
                            cx,
                            move |this, cx| this.load_theme_listing_preview(&id, cx),
                        ),
                    )),
            );
        }
        return box_el;
    };

    let pinned = package.manifest.pinned.as_deref();
    let dark = pinned.map_or(lp.dark.unwrap_or(t.dark), |m| m == "dark");
    let cover = package.art.covers[usize::from(dark)].clone();
    let has_cover = cover.is_some();
    let screen = match lp.screen {
        Some(Screen::Image) if !has_cover => Screen::Session,
        Some(other) => other,
        None if has_cover => Screen::Image,
        None => Screen::Session,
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

    let modes = if pinned.is_some() {
        let label = if dark {
            t.setting("marketplace:themes.modeOnly.dark")
        } else {
            t.setting("marketplace:themes.modeOnly.light")
        };
        row()
            .gap(px(5.))
            .child(icon("SquareLock02Icon", 13., t.c("shell-muted")))
            .child(note(t, label))
    } else {
        segmented_small(
            t,
            "theme-listing-mode",
            dark,
            &[
                (false, t.setting("appearance.colorMode.light")),
                (true, t.setting("appearance.colorMode.dark")),
            ],
            cx,
            |this, target, _, cx| {
                this.settings.appearance.themes.manager.listing_preview.dark = Some(target);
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
            "theme-listing-screen",
            screen,
            &labels,
            cx,
            |this, target, _, cx| {
                this.settings
                    .appearance
                    .themes
                    .manager
                    .listing_preview
                    .screen = Some(target);
                cx.notify();
            },
        ))
        .child(modes);

    let meta = package.manifest.listing.as_ref();
    let source_tag = meta.map(|m| match m.preview_source.as_str() {
        "installed" => t.tr("Installed preview", "已安装预览"),
        "summary" => t.tr("Color summary preview", "配色摘要预览"),
        _ => t.tr("Live package preview", "完整主题包预览"),
    });
    let header = row()
        .w_full()
        .flex_wrap()
        .gap(px(8.))
        .justify_between()
        .child(
            row()
                .gap(px(8.))
                .child(
                    note(t, t.setting("marketplace:themes.tweaks.livePreview"))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .when_some(source_tag, |el, tag| el.child(note(t, tag))),
        )
        .child(controls);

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

    let mut out = col().w_full().min_w_0().gap(px(10.)).child(header);
    if screen == Screen::Image
        && let Some(image) = cover
    {
        out = out.child(paint::always_protected(|| {
            render_cover(preview_theme, &image, stage.metric("radius-card", 12.))
        }));
    } else {
        out = out.child(paint::always_protected(|| stage.render()));
    }

    let swatch_keys = [
        "bg-app",
        "bg-sidebar",
        "text-primary",
        "control-on",
        "success",
        "warning",
    ];
    let mut swatches = row().flex_wrap().gap(px(6.)).items_center();
    for key in swatch_keys {
        if let Some(rgb) = variant.colors.get(key) {
            swatches = swatches.child(
                div()
                    .size(px(14.))
                    .rounded_full()
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(rgba(*rgb)),
            );
        }
    }
    if let Some(m) = meta {
        let mut meta_parts: Vec<String> = Vec::new();
        if !m.version.is_empty() {
            meta_parts.push(format!("v{}", m.version));
        }
        if !m.parts.is_empty() {
            let names: Vec<&str> = m
                .parts
                .iter()
                .take(5)
                .filter_map(|p| match p.as_str() {
                    "colors" => Some(t.setting("marketplace:themes.parts.colors")),
                    "fonts" => Some(t.setting("marketplace:themes.parts.fonts")),
                    "shape" => Some(t.setting("marketplace:themes.parts.shape")),
                    "type" => Some(t.setting("marketplace:themes.parts.type")),
                    "density" => Some(t.setting("marketplace:themes.parts.density")),
                    "components" => Some(t.setting("marketplace:themes.parts.components")),
                    "background" => Some(t.setting("marketplace:themes.parts.background")),
                    "icons" => Some(t.setting("marketplace:themes.parts.icons")),
                    "sounds" => Some(t.setting("marketplace:themes.parts.sounds")),
                    "code" => Some(t.setting("marketplace:themes.parts.code")),
                    "css" => Some(t.setting("marketplace:themes.parts.css")),
                    _ => None,
                })
                .collect();
            if !names.is_empty() {
                meta_parts.push(names.join(" · "));
            }
        }
        if !meta_parts.is_empty() {
            swatches = swatches.child(note(t, meta_parts.join(" · ")).ml(px(6.)));
        }
    }
    out = out.child(swatches);

    let other_count = if pinned.is_none() {
        package.variant(!dark).contrast_count
    } else {
        0
    };
    let total_contrast = variant.contrast_count + other_count;
    if total_contrast > 0 {
        if !variant.contrast.is_empty() || !package.variant(!dark).contrast.is_empty() {
            out = out.child(paint::always_protected(|| {
                stage.contrast(t, state, other_count, cx)
            }));
        } else {
            out = out.child(paint::always_protected(|| {
                row()
                    .w_full()
                    .gap(px(8.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("warning-tint"))
                    .border_1()
                    .border_color(t.c("warning").opacity(0.42))
                    .child(icon("Alert02Icon", 15., t.c("warning")))
                    .child(
                        note(
                            t,
                            t.setting("marketplace:themes.contrastWarningSummary")
                                .replace("{{count}}", &total_contrast.to_string()),
                        )
                        .text_color(t.c("warning")),
                    )
            }));
        }
    }

    if let Some(m) = meta {
        if let Some(issue) = m.compatibility_issue.as_deref() {
            let detail = theme_error_detail(
                t,
                issue,
                m.required_version.as_deref(),
                m.compatibility_detail.as_deref(),
            );
            out = out.child(paint::always_protected(|| {
                col()
                    .w_full()
                    .gap(px(4.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("warning-tint"))
                    .border_1()
                    .border_color(t.c("danger").opacity(0.45))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(icon("Alert02Icon", 14., t.c("danger")))
                            .child(
                                note(t, t.tr("Theme is not compatible", "该主题不兼容"))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("danger")),
                            ),
                    )
                    .child(note(t, detail).text_color(t.c("danger")))
            }));
        }
        if m.has_css {
            out = out.child(paint::always_protected(|| {
                col()
                    .w_full()
                    .gap(px(4.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(icon("InformationCircleIcon", 14., t.c("shell-muted")))
                            .child(
                                note(t, t.setting("marketplace:themes.cssNote.title"))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink")),
                            ),
                    )
                    .child(note(t, t.setting("marketplace:themes.cssNote.description")))
            }));
        }
        if m.has_components {
            out = out.child(paint::always_protected(|| {
                note(
                    t,
                    t.tr(
                        "Includes custom HTML component templates. GPUI applies this theme's colors, fonts, backgrounds, icons, and sounds while keeping native controls.",
                        "此主题包含自定义 HTML 组件模板。GPUI 会完整应用配色、字体、背景、图标与提示音，组件交互保持原生控件。",
                    ),
                )
                .p(px(10.))
                .rounded(px(8.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"))
            }));
        }
    }

    out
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
