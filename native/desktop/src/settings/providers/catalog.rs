//! Provider picker and the compact empty-state catalog share the same host manifest.
use std::sync::{Arc, LazyLock};

use crate::{
    Workbench,
    providers_live::catalog::Preset,
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, FontWeight, RenderImage, div, img, prelude::*, px};
use gpui_component::input::Input;

macro_rules! brand {
    ($id:literal, $dark:expr) => {
        brand!("../../../assets/providers/", $id, $dark)
    };
    ($root:literal, $id:literal, $dark:expr) => {{
        static MARK: LazyLock<[Arc<RenderImage>; 2]> = LazyLock::new(|| {
            let source = include_str!(concat!($root, $id, ".svg"));
            // Upstream uses CSS sizing. Resolve both the 1em pictograms and
            // the 512px partner marks to one small, immediately usable frame.
            ["#171717", "#f4f4f4"].map(|ink| {
                crate::settings::appearance::render_icon(
                    source.replace("currentColor", ink).as_bytes(),
                    64,
                )
            })
        });
        MARK[usize::from($dark)].clone()
    }};
}

pub(in crate::settings) fn mark(t: Theme, key: &str, local: bool, size: f32) -> Div {
    let wrapper = row().flex_shrink_0().size(px(size)).justify_center();
    let asset = match key {
        "apophiscode" => brand!("marks/", "apophiscode", t.dark),
        "codecat" => brand!("marks/", "codecat", t.dark),
        "hrouter" => brand!("marks/", "hrouter", t.dark),
        "modelgo" => brand!("marks/", "modelgo", t.dark),
        "nexa" | "nexa-api" => brand!("marks/", "nexa", t.dark),
        "packycode" => brand!("marks/", "packycode", t.dark),
        "anthropic" => brand!("anthropic", t.dark),
        "ark" => brand!("ark", t.dark),
        "azure" => brand!("azure", t.dark),
        "baichuan" => brand!("baichuan", t.dark),
        "bailian" => brand!("bailian", t.dark),
        "bedrock" => brand!("bedrock", t.dark),
        "deepseek" => brand!("deepseek", t.dark),
        "fireworks" => brand!("fireworks", t.dark),
        "gemini" => brand!("gemini", t.dark),
        "grok" => brand!("grok", t.dark),
        "groq" => brand!("groq", t.dark),
        "hunyuan" => brand!("hunyuan", t.dark),
        "infistar" => brand!("infistar", t.dark),
        "kimi" => brand!("kimi", t.dark),
        "lmstudio" => brand!("lmstudio", t.dark),
        "longcat" => brand!("longcat", t.dark),
        "magpie" => brand!("magpie", t.dark),
        "mimo" => brand!("mimo", t.dark),
        "minimax" => brand!("minimax", t.dark),
        "mistral" => brand!("mistral", t.dark),
        "modelscope" => brand!("modelscope", t.dark),
        "novita" => brand!("novita", t.dark),
        "ollama" => brand!("ollama", t.dark),
        "openai" => brand!("openai", t.dark),
        "openrouter" => brand!("openrouter", t.dark),
        "ppio" => brand!("ppio", t.dark),
        "qianfan" => brand!("qianfan", t.dark),
        "qiniu" => brand!("qiniu", t.dark),
        "sensenova" => brand!("sensenova", t.dark),
        "siliconflow" => brand!("siliconflow", t.dark),
        "spark" => brand!("spark", t.dark),
        "stepfun" => brand!("stepfun", t.dark),
        "together" => brand!("together", t.dark),
        "vertex" => brand!("vertex", t.dark),
        "vllm" => brand!("vllm", t.dark),
        "yi" => brand!("yi", t.dark),
        "yuyu" => brand!("yuyu", t.dark),
        "zhipu" => brand!("zhipu", t.dark),
        _ => {
            return wrapper.child(icon(
                if local {
                    "ComputerIcon"
                } else {
                    "ServerStack02Icon"
                },
                size,
                t.c("shell-ink"),
            ));
        }
    };
    wrapper.child(img(asset).size(px(size)))
}

fn heading(t: Theme, label: String, hint: Option<&'static str>, partner: bool) -> Div {
    row()
        .pt(px(10.))
        .pb(px(6.))
        .gap(px(8.))
        .flex_wrap()
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink"))
                .child(label),
        )
        .when_some(hint, |d, text| {
            d.child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-faint"))
                    .child(text),
            )
        })
        .when(partner, |d| {
            d.child(div().flex_1()).child(
                div()
                    .id("provider-partner-apply")
                    .role(gpui::Role::Link)
                    .cursor_pointer()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("control-on"))
                    .child(t.setting("providers.catalog.becomePartner"))
                    .on_click(|_, _, cx| cx.open_url("https://kettu.sh/partners")),
            )
        })
}

fn grid(
    t: Theme,
    cols: usize,
    items: &[(usize, &Preset)],
    partner: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut grid = col().mx(px(-8.));
    for group in items.chunks(cols) {
        let mut line = row().w_full().gap(px(4.));
        for &(index, preset) in group {
            let title = preset.title(t).to_owned();
            let text = col()
                .min_w_0()
                .flex_1()
                .gap(px(1.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(t.ui))
                        .text_color(t.c("shell-ink"))
                        .when(partner, |d| d.font_weight(FontWeight::MEDIUM))
                        .child(title.clone()),
                )
                .when(partner && !preset.hint(t).is_empty(), |d| {
                    d.child(
                        div()
                            .truncate()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-muted"))
                            .child(preset.hint(t).to_owned()),
                    )
                });
            line = line.child(
                row()
                    .id(("provider-preset", index))
                    .flex_1()
                    .min_w_0()
                    .min_h(px(if partner { 48. } else { 34. }))
                    .px(px(8.))
                    .rounded(px(7.))
                    .gap(px(if partner { 10. } else { 8. }))
                    .cursor_pointer()
                    .role(gpui::Role::Button)
                    .aria_label(title)
                    .focusable()
                    .tab_stop(true)
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .focus_visible(|s| s.bg(t.c("shell-select")))
                    .child(mark(
                        t,
                        &preset.icon,
                        preset.local,
                        if partner { 28. } else { 18. },
                    ))
                    .child(text)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_provider_preset(index, window, cx)
                    })),
            );
        }
        for _ in group.len()..cols {
            line = line.child(div().flex_1().min_w_0());
        }
        grid = grid.child(line);
    }
    grid
}

pub(super) fn render(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = &this.live_providers;
    let browsing = state.browsing;
    let cols = if this.settings.narrow_page { 2 } else { 3 };
    let presets = state
        .catalog
        .as_ref()
        .map_or(&[][..], |catalog| catalog.presets.as_slice());
    let count = presets.len().to_string();
    let mut body = col().w_full().min_w_0().gap(px(8.));
    let mut filter = String::new();
    if browsing && let Some(input) = &state.inputs.search {
        filter = input.read(cx).value().trim().to_lowercase();
        body = body.child(
            row()
                .px(px(10.))
                .min_h(px(34.))
                .gap(px(6.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(icon("Search01Icon", 15., t.c("shell-muted")))
                .child(
                    Input::new(input)
                        .appearance(false)
                        .bordered(false)
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui)),
                ),
        );
    }

    if filter.is_empty() {
        for (group, key, hint) in [
            (
                "partner",
                "providers.catalog.groupPartners",
                Some("providers.catalog.groupPartnersHint"),
            ),
            ("common", "providers.catalog.groupCommon", None),
            (
                "coding_plan",
                "providers.catalog.groupCodingPlans",
                Some("providers.catalog.groupCodingPlansHint"),
            ),
            ("more", "providers.catalog.groupMore", None),
            (
                "local",
                "providers.catalog.groupLocal",
                Some("providers.catalog.groupLocalHint"),
            ),
        ] {
            if !browsing && !matches!(group, "partner" | "common") {
                continue;
            }
            let items: Vec<_> = presets
                .iter()
                .enumerate()
                .filter(|(_, p)| p.catalog_group == group)
                .collect();
            if items.is_empty() {
                continue;
            }
            let partner = group == "partner";
            body = body.child(
                col()
                    .child(heading(
                        t,
                        t.setting(key).to_owned(),
                        hint.map(|k| t.setting(k)),
                        partner,
                    ))
                    .child(grid(t, cols, &items, partner, cx)),
            );
        }
    } else {
        let mut matched = false;
        for (by_name, key) in [
            (true, "providers.catalog.searchNameMatches"),
            (false, "providers.catalog.searchModelMatches"),
        ] {
            let items: Vec<_> = presets
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    p.name_matches(&filter) == by_name && (by_name || p.model_matches(&filter))
                })
                .collect();
            if items.is_empty() {
                continue;
            }
            matched = true;
            body = body.child(
                col()
                    .child(heading(
                        t,
                        t.setting(key).replace("{{query}}", &filter),
                        None,
                        false,
                    ))
                    .child(grid(t, cols, &items, false, cx)),
            );
        }
        if !matched {
            body = body.child(
                div()
                    .py(px(12.))
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("providers.catalog.noResults")),
            );
        }
    }
    body.child(
        row()
            .flex_wrap()
            .mt(px(10.))
            .gap(px(8.))
            .text_size(px(t.ui))
            .when(!browsing, |d| {
                d.child(
                    row()
                        .id("provider-catalog-all")
                        .role(gpui::Role::Button)
                        .cursor_pointer()
                        .gap(px(4.))
                        .text_color(t.c("control-on"))
                        .child(icon("ArrowRight01Icon", 12., t.c("control-on")))
                        .child(
                            t.setting("providers.catalog.viewAll")
                                .replace("{{count}}", &count),
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_provider_catalog(window, cx)
                        })),
                )
                .child(div().text_color(t.c("shell-faint")).child("·"))
            })
            .child(
                row()
                    .id("provider-catalog-custom")
                    .cursor_pointer()
                    .role(gpui::Role::Button)
                    .gap(px(4.))
                    .text_color(t.c("control-on"))
                    .child(icon("Add01Icon", 12., t.c("control-on")))
                    .child(t.setting(if browsing {
                        "providers.catalog.enterCustomAddress"
                    } else {
                        "providers.catalog.customAddress"
                    }))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_create_provider_editor(window, cx)
                    })),
            )
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-faint"))
                    .child(t.setting("providers.catalog.customAddressHint")),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brand_marks_are_ready_for_first_paint_in_both_themes() {
        for dark in [false, true] {
            for mark in [
                brand!("marks/", "apophiscode", dark),
                brand!("marks/", "codecat", dark),
                brand!("marks/", "hrouter", dark),
                brand!("marks/", "modelgo", dark),
                brand!("marks/", "nexa", dark),
                brand!("marks/", "packycode", dark),
                brand!("infistar", dark),
                brand!("yuyu", dark),
                brand!("openai", dark),
            ] {
                let pixels = mark.as_bytes(0).unwrap();
                assert_eq!(pixels.len(), 64 * 64 * 4);
                assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] == 255));
            }
        }
    }
}
