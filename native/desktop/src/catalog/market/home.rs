//! Category previews only use entries already available to the current workspace.
use gpui::{AnyElement, Div, FontWeight, Window, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;

use super::cards::{CARD_GAP, card_grid};
use super::rail::{KIND_FILTERS, RailNavTarget};
use crate::Workbench;
use crate::catalog::data::TileBrand;
use crate::catalog::widgets::{tile_accent_color, tile_watermark_svg};
use crate::catalog::{MarketKindFilter, MarketSubView};
use crate::market_live::{LiveCommunityItem, LiveDetailTarget};
use crate::ui::{
    Theme, col, icon,
    motion::{Fill, GlideFill},
    row, test_target,
};

pub(super) enum PreviewTarget {
    Demo(&'static str),
    Live(LiveDetailTarget),
}

pub(super) struct Preview {
    pub title: String,
    pub description: String,
    pub icon: AnyElement,
    pub target: PreviewTarget,
}

fn featured_flow<'a>(
    items: impl Iterator<Item = &'a LiveCommunityItem>,
) -> Option<&'a LiveCommunityItem> {
    items
        .filter(|item| item.kind == "workflow" && item.steps_count > 1)
        .min_by_key(|item| item.slug != "safe-refactor")
}

pub(super) fn workflow_preview<'a>(
    items: impl Iterator<Item = &'a LiveCommunityItem>,
    t: Theme,
) -> Option<Preview> {
    let item = featured_flow(items)?;
    let count = item.steps_count;
    let scale = t.ui_scale();
    let mut steps = row().min_w_0().max_w_full().overflow_hidden();
    // The directory gives a count. Only the detail view has the actual step definitions.
    for index in 0..count.min(5) {
        if index > 0 {
            steps = steps.child(div().w(px(7. * scale)).h(px(1.)).bg(t.c("border-default")));
        }
        steps = steps.child(
            row()
                .size(px(24. * scale))
                .rounded(px(7.))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"))
                .text_color(t.c("shell-ink"))
                .text_size(px(12. * scale))
                .justify_center()
                .child((index + 1).to_string()),
        );
    }
    if count > 5 {
        steps = steps.child(
            div()
                .ml(px(5.))
                .text_size(px(12. * scale))
                .text_color(t.c("text-secondary"))
                .child(format!("+{}", count - 5)),
        );
    }
    Some(Preview {
        title: if t.zh {
            format!("{} · {count} 步", item.name)
        } else {
            format!("{} · {count} steps", item.name)
        },
        description: item.description.clone(),
        icon: steps.into_any_element(),
        target: PreviewTarget::Live(LiveDetailTarget::Community(item.id.clone())),
    })
}

pub(super) fn kind_line(kind: MarketKindFilter, t: Theme) -> &'static str {
    match kind {
        MarketKindFilter::Mcp => t.tr(
            "Connect services so agents can read and write there.",
            "连接常用服务，让智能体直接读写其中的内容。",
        ),
        MarketKindFilter::Skills => t.tr(
            "Teach agents a skill they can use when a task calls for it.",
            "教智能体一种做法，它会在需要时使用。",
        ),
        MarketKindFilter::Workflows => t.tr(
            "Run a task in steps and pause where you decide.",
            "让任务分步执行，在你指定的环节停下来等你。",
        ),
        MarketKindFilter::Plugins => t.tr(
            "Add features to Kettu, such as replying in Telegram.",
            "为 Kettu 增加功能，比如在 Telegram 里回复消息。",
        ),
        MarketKindFilter::All => kind.subtitle(t),
    }
}

fn fallback(kind: MarketKindFilter) -> TileBrand {
    match kind {
        MarketKindFilter::Mcp => TileBrand::Kettu,
        MarketKindFilter::Skills => TileBrand::ReviewViolet,
        MarketKindFilter::Workflows => TileBrand::WorkflowTeal,
        MarketKindFilter::Plugins | MarketKindFilter::All => TileBrand::DesignTeal,
    }
}

pub(super) fn kind_cards(
    width: f32,
    t: Theme,
    mut preview: impl FnMut(MarketKindFilter, usize, f32, &mut gpui::Context<Workbench>) -> Vec<Preview>,
    window: &mut Window,
    cx: &mut gpui::Context<Workbench>,
) -> Div {
    let scale = t.ui_scale();
    let columns = if width >= 3. * 226. * scale + 2. * CARD_GAP {
        3
    } else if width >= 2. * 226. * scale + CARD_GAP {
        2
    } else {
        1
    };
    let card_width = (width + CARD_GAP) / columns as f32 - CARD_GAP;
    let size = 42. * scale;
    let room = card_width - 40.;
    let across = ((room / (size + 10.)).floor() as usize).clamp(1, 4);
    let mut cards = Vec::new();
    for kind in KIND_FILTERS {
        let target = RailNavTarget::for_kind(kind);
        let wide = matches!(kind, MarketKindFilter::Mcp | MarketKindFilter::Skills)
            && room >= 4. * (size + 10.) + 156. * scale;
        let flow = kind == MarketKindFilter::Workflows;
        let capacity = if flow {
            1
        } else if wide {
            8
        } else {
            across
        };
        let art_width = if flow {
            room.max(1.)
        } else {
            (size + 10.) * across as f32
        };
        let entries = preview(kind, capacity, size, cx);
        let label = target.label(t);
        let info = col()
            .min_w_0()
            .gap(px(4.))
            .when(wide, |el| el.flex_1())
            .child(
                row()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16. * scale))
                            .line_height(px(22. * scale))
                            .text_color(t.c("fill-ink"))
                            .child(label),
                    )
                    .child(icon("ArrowRight01Icon", 15., t.c("shell-muted"))),
            )
            .child(
                div()
                    .text_size(px(t.ui))
                    .line_height(px(19. * scale))
                    .text_color(t.c("text-secondary"))
                    .child(kind_line(kind, t)),
            );
        let id = target.element_id("home");
        let fill = GlideFill::default();
        let hovered =
            window.use_keyed_state(target.element_id("home-hover"), cx, |_, _| None::<usize>);
        let active = *hovered.read(cx);
        let mut art = row()
            .relative()
            .flex_none()
            .flex_wrap()
            .w(px(art_width))
            .child(fill.layer(Fill::Rail, t));
        if entries.is_empty() {
            let tile = fallback(kind);
            art = art.child(tile_watermark_svg(
                tile,
                size,
                tile_accent_color(tile, t).opacity(0.7),
            ));
        }
        let focuses: Vec<_> = (0..entries.len())
            .map(|i| {
                window
                    .use_keyed_state((target.element_id("home-focus"), i), cx, |_, cx| {
                        cx.focus_handle().tab_stop(i == 0)
                    })
                    .read(cx)
                    .clone()
            })
            .collect();
        for (index, entry) in entries.into_iter().enumerate() {
            let key = format!("{id}-item-{index}");
            let tip = if entry.description.is_empty() {
                entry.title.clone()
            } else {
                format!("{}\n{}", entry.title, entry.description)
            };
            let hovered = hovered.clone();
            let handles = focuses.clone();
            let item = test_target(row(), &key)
                .id(gpui::SharedString::from(key))
                .role(gpui::Role::Button)
                .aria_label(entry.title)
                .track_focus(&focuses[index])
                .relative()
                .flex_none()
                .h(px(size + 10.))
                .w(px(if flow { art_width } else { size + 10. }))
                .justify_center()
                .rounded(px(12.))
                .cursor_pointer()
                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                .when(active == Some(index), |el| el.child(fill.target()))
                .on_hover(move |&over, _, cx| {
                    hovered.update(cx, |slot, cx| {
                        if over {
                            *slot = Some(index);
                        } else if *slot == Some(index) {
                            *slot = None;
                        } else {
                            return;
                        }
                        cx.notify();
                    });
                })
                .on_key_down(move |event, window, cx| {
                    if event.keystroke.modifiers.modified() {
                        return;
                    }
                    let len = handles.len();
                    let next = match event.keystroke.key.as_str() {
                        "left" | "up" => (index + len - 1) % len,
                        "right" | "down" => (index + 1) % len,
                        _ => return,
                    };
                    handles[next].focus(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.select_market_section(target, window, cx);
                    match &entry.target {
                        PreviewTarget::Demo(id) => {
                            this.catalog.market_view = MarketSubView::ItemDetail((*id).to_owned());
                            cx.notify();
                        }
                        PreviewTarget::Live(item) => this.open_live_market_detail(item.clone(), cx),
                    }
                }))
                .child(entry.icon);
            art = art.child(item);
        }
        let card = test_target(if wide { row() } else { col() }, &id)
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(label)
            .w_full()
            .min_w_0()
            .min_h(px(if wide { 156. } else { 184. } * scale))
            .h_full()
            .py(px(18.))
            .px(px(20.))
            .gap(px(12.))
            .justify_between()
            .rounded(px(16.))
            .bg(t.c("bg-subtle").opacity(0.66))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
            .when(active.is_none(), |el| {
                el.hover(move |s| s.bg(t.c("bg-subtle")))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_market_section(target, window, cx)
            }))
            .child(info)
            .child(art);
        cards.push(card.into_any_element());
    }
    card_grid(cards, columns)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flow_preview_prefers_the_featured_multistep_workflow_when_listed() {
        let listing = |slug: &str, kind: &str, count: usize| -> LiveCommunityItem {
            serde_json::from_value(serde_json::json!({
                "id": slug, "name": slug, "slug": slug, "handle": "studio",
                "kind": kind, "stepsCount": count
            }))
            .unwrap()
        };
        let entries = [
            listing("single", "workflow", 1),
            listing("helper", "skill", 3),
            listing("review", "workflow", 4),
            listing("safe-refactor", "workflow", 7),
        ];
        assert!(featured_flow(entries[..2].iter()).is_none());
        assert_eq!(featured_flow(entries[..3].iter()).unwrap().id, "review");
        assert_eq!(featured_flow(entries.iter()).unwrap().id, "safe-refactor");
    }
}
