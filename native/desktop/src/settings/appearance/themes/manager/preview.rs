//! The installed-theme preview follows the current app mode unless the theme
//! provides a single variant. Resolve missing tokens against the built-in
//! palette of that variant, independently of the currently selected package.
use super::*;
use gpui::{Hsla, relative};

fn preview_mode(t: Theme, entry: &Entry) -> bool {
    match entry.pinned.as_deref() {
        Some("dark") => true,
        Some("light") => false,
        _ => t.dark,
    }
}

pub(super) fn swatch(t: Theme, entry: &Entry) -> Div {
    let dark = preview_mode(t, entry);
    let palette = if dark { &entry.dark } else { &entry.light };
    let base = Theme {
        dark,
        reduce_transparency: false,
        ..t
    };
    let color = |token: &str| -> Hsla {
        palette
            .get(token)
            .map(|value| rgba(*value).into())
            .unwrap_or_else(|| paint::always_protected(|| base.c(token)))
    };
    let accent = color("primary-to");
    let paper = color("bg-app");
    let bar = |width: f32, height: f32, alpha: f32| {
        div()
            .w(relative(width))
            .h(px(height))
            .rounded_full()
            .bg(accent)
            .opacity(alpha)
    };
    row()
        .flex_none()
        .w(px(58.))
        .h(px(40.))
        .rounded(px(8.))
        .overflow_hidden()
        .border(px(0.5))
        .border_color(t.c("border-subtle"))
        .bg(color("bg-sidebar"))
        .p(px(5.))
        .gap(px(4.))
        .child(
            col()
                .h_full()
                .w(relative(0.26))
                .pt(px(3.))
                .gap(px(3.))
                .child(bar(1., 3., 0.5))
                .child(bar(1., 3., 0.3))
                .child(div().w_full().h(px(6.)).rounded(px(2.)).bg(paper))
                .child(bar(1., 3., 0.3)),
        )
        .child(
            col()
                .h_full()
                .flex_1()
                .rounded(px(5.))
                .bg(paper)
                .p(px(4.))
                .gap(px(2.))
                .child(bar(0.5, 3., 1.))
                .child(bar(0.8, 2., 0.25))
                .child(bar(0.64, 2., 0.25))
                .child(
                    div()
                        .mt_auto()
                        .self_end()
                        .w(relative(0.26))
                        .h(px(5.))
                        .rounded_full()
                        .bg(color("control-on")),
                ),
        )
}

pub(super) fn metadata(t: Theme, entry: &Entry) -> Div {
    let group = row().min_w_0().flex_wrap().gap_x(px(10.)).gap_y(px(4.));
    let label = match entry.source.as_str() {
        "builtin" => {
            return group
                .child(note(t, t.setting("appearance.theme.builtIn")))
                .child(note(t, t.setting("marketplace:themes.modesBoth")));
        }
        "marketplace" => t.setting("marketplace:themes.fromMarketplace").to_owned(),
        "github" => match entry.repo.as_deref() {
            Some(repo) => format!("GitHub · {repo}"),
            None => "GitHub".to_owned(),
        },
        "plugin" => t
            .setting("appearance.theme.plugin")
            .replace("{{plugin}}", entry.plugin.as_deref().unwrap_or_default()),
        _ => t.setting("appearance.theme.file").to_owned(),
    };
    let version = entry.listing_version.as_ref().or(entry.version.as_ref());
    let source = match version.filter(|v| !v.is_empty() && entry.source != "plugin") {
        Some(version) => format!("{label} · v{version}"),
        None => label,
    };
    let mut group = group.child(note(t, source).min_w_0());
    let parts = entry
        .badges
        .iter()
        .filter_map(|key| {
            Some(match key.as_str() {
                "colors" => t.setting("marketplace:themes.parts.colors"),
                "fonts" => t.setting("marketplace:themes.parts.fonts"),
                "shape" => t.setting("marketplace:themes.parts.shape"),
                "type" => t.setting("marketplace:themes.parts.type"),
                "density" => t.setting("marketplace:themes.parts.density"),
                "components" => t.setting("marketplace:themes.parts.components"),
                "background" => t.setting("marketplace:themes.parts.background"),
                "icons" => t.setting("marketplace:themes.parts.icons"),
                "sounds" => t.setting("marketplace:themes.parts.sounds"),
                "code" => t.setting("marketplace:themes.parts.code"),
                "css" => t.setting("marketplace:themes.parts.css"),
                _ => return None,
            })
        })
        .take(4)
        .collect::<Vec<_>>();
    if !parts.is_empty() {
        group = group.child(note(t, parts.join(" · ")).min_w_0());
    }
    let count = entry.options.len();
    if count > 0 {
        let template = if count == 1 {
            t.setting("marketplace:themes.optionsCount_one")
        } else {
            t.setting("marketplace:themes.optionsCount_other")
        };
        group = group.child(note(t, template.replace("{{count}}", &count.to_string())));
    }
    group
}

fn contrast_tooltip(t: Theme, entry: &Entry) -> String {
    let mut lines = vec![t.setting("appearance.theme.lowContrast").to_owned()];
    for issue in entry.contrast.iter().take(10) {
        let mode = if issue.mode == "dark" {
            t.setting("appearance.colorMode.dark")
        } else {
            t.setting("appearance.colorMode.light")
        };
        let ratio = (issue.ratio * 100.).floor() / 100.;
        lines.push(
            t.setting("appearance.theme.contrastPair")
                .replace("{{mode}}", mode)
                .replace("{{fg}}", &issue.fg)
                .replace("{{bg}}", &issue.bg)
                .replace("{{ratio}}", &format!("{ratio:.2}")),
        );
    }
    let remaining = entry.contrast_count.saturating_sub(lines.len() - 1);
    if remaining > 0 {
        lines.push(
            t.setting("appearance.theme.contrastMore")
                .replace("{{count}}", &remaining.to_string()),
        );
    }
    lines.join("\n")
}

pub(super) fn contrast(t: Theme, entry: &Entry, index: usize) -> Stateful<Div> {
    let hint = contrast_tooltip(t, entry);
    paint::always_protected(|| {
        row()
            .id(("theme-contrast", index))
            .aria_label(t.setting("appearance.theme.lowContrast"))
            .child(icon("Alert02Icon", 14., t.c("warning")))
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_pins_single_mode_and_truncates_contrast_at_the_check_boundary() {
        let t = Theme {
            zh: false,
            dark: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let mut item: Entry = serde_json::from_value(json!({
            "pinned":"dark",
            "contrast":[{"mode":"dark","fg":"text-primary","bg":"bg-app","ratio":4.499}],
            "contrastCount":3
        }))
        .unwrap();
        assert!(preview_mode(t, &item));
        item.pinned = None;
        assert!(!preview_mode(t, &item));
        let text = contrast_tooltip(t, &item);
        assert!(text.contains("text-primary on bg-app, 4.49:1"));
        assert!(text.contains("and 2 more"));
    }
}
