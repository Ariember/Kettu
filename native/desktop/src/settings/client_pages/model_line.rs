//! The composer label is saved as one value. A drag only changes the sample until drop.
use std::{cell::Cell, rc::Rc};

use gpui::{
    Context, CursorStyle, Div, DragMoveEvent, Empty, FocusHandle, FontWeight, KeyDownEvent, Role,
    Stateful, Window, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Workbench,
    settings::controls::{ghost_btn_small, setting_block_row},
    ui::{Theme, agents::agent_mark, col, icon, row},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ModelLinePart {
    Model,
    Effort,
    Source,
}

impl ModelLinePart {
    const ALL: [Self; 3] = [Self::Model, Self::Effort, Self::Source];

    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Model => t.setting("conversation.modelLine.parts.model"),
            Self::Effort => t.setting("conversation.modelLine.parts.effort"),
            Self::Source => t.setting("conversation.modelLine.parts.source"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ModelLineSource {
    #[default]
    Nearest,
    Full,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(from = "Value")]
pub(crate) struct ModelLine {
    pub(crate) order: [ModelLinePart; 3],
    pub(crate) hidden: Vec<ModelLinePart>,
    pub(crate) source: ModelLineSource,
}

impl Default for ModelLine {
    fn default() -> Self {
        Self {
            order: ModelLinePart::ALL,
            hidden: Vec::new(),
            source: ModelLineSource::Nearest,
        }
    }
}

impl From<Value> for ModelLine {
    fn from(value: Value) -> Self {
        // Match readModelLine when a different client added parts or omitted old ones.
        let parts = |key: &str| {
            let mut result = Vec::new();
            if let Some(list) = value[key].as_array() {
                for item in list {
                    if item.is_string()
                        && let Ok(part) = ModelLinePart::deserialize(item)
                        && !result.contains(&part)
                    {
                        result.push(part);
                    }
                }
            }
            result
        };
        let mut order = parts("order");
        for part in ModelLinePart::ALL {
            if !order.contains(&part) {
                order.push(part);
            }
        }
        let mut hidden = parts("hidden");
        hidden.retain(|part| *part != ModelLinePart::Model);
        Self {
            order: order.try_into().expect("one of each model part"),
            hidden,
            source: if value["source"] == "full" {
                ModelLineSource::Full
            } else {
                ModelLineSource::Nearest
            },
        }
    }
}

impl ModelLine {
    pub(crate) fn visible(&self, part: ModelLinePart) -> bool {
        !self.hidden.contains(&part)
    }

    pub(crate) fn shown_parts(&self) -> impl Iterator<Item = ModelLinePart> + '_ {
        self.order.into_iter().filter(|part| self.visible(*part))
    }

    pub(crate) fn source_text(&self, source: &str, upstream: &str) -> String {
        if upstream.is_empty() {
            source.to_owned()
        } else if self.source == ModelLineSource::Full && !source.is_empty() {
            format!("{source} · {upstream}")
        } else {
            upstream.to_owned()
        }
    }

    fn toggle(&mut self, part: ModelLinePart) {
        if part == ModelLinePart::Model {
            return;
        }
        if self.visible(part) {
            self.hidden.push(part);
        } else {
            self.hidden.retain(|item| *item != part);
        }
    }

    fn moved(&self, part: ModelLinePart, to: usize) -> [ModelLinePart; 3] {
        let mut order = self.order;
        let Some(from) = order.iter().position(|item| *item == part) else {
            return order;
        };
        if to >= order.len() {
            return order;
        }
        if from < to {
            order[from..=to].rotate_left(1);
        } else if from > to {
            order[to..=from].rotate_right(1);
        }
        order
    }
}

fn move_part(this: &mut Workbench, part: ModelLinePart, index: usize, cx: &mut Context<Workbench>) {
    let line = &mut this.settings.model_line;
    let order = line.moved(part, index);
    if order != line.order {
        line.order = order;
        this.sync_live_settings(cx);
    }
    cx.notify();
}

#[derive(Clone)]
struct Editor {
    handles: [FocusHandle; 3],
    preview: Rc<Cell<Option<[ModelLinePart; 3]>>>,
}

impl Editor {
    fn part(
        &self,
        this: &Workbench,
        part: ModelLinePart,
        index: usize,
        cx: &mut Context<Workbench>,
    ) -> Stateful<Div> {
        let t = this.theme;
        let on = this.settings.model_line.visible(part);
        let fixed = part == ModelLinePart::Model;
        let label = part.label(t);
        let hint = t.setting("conversation.modelLine.sortHint");
        let help = if fixed {
            format!("{} {hint}", t.setting("conversation.modelLine.always"))
        } else {
            hint.to_owned()
        };
        let drag = self.preview.clone();
        let drop_preview = self.preview.clone();
        let color = t.c(if on { "control-on" } else { "shell-muted" });
        row()
            .id(("model-line-part", part as usize))
            .role(Role::Switch)
            .track_focus(&self.handles[part as usize])
            .aria_label(label)
            .aria_description(help.clone())
            .aria_toggled(on.into())
            .tooltip(move |window, cx| Tooltip::new(help.clone()).build(window, cx))
            .cursor(CursorStyle::OpenHand)
            .gap(px(5.))
            .h(px(28. * t.ui_scale()))
            .px(px(10.))
            .rounded_full()
            .border_1()
            .border_color(t.c(if on { "control-on" } else { "border-default" }))
            .bg(t.c(if on { "control-on-tint" } else { "shell-card" }))
            .text_size(px(t.ui - 1.))
            .text_color(color)
            .hover(|s| s.border_color(t.c("control-on")))
            .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
            .child(icon("DragDropVerticalIcon", 15., color))
            .when(on, |el| el.child(icon("Tick02Icon", 13., color)))
            .child(label)
            .when(!fixed, |el| {
                el.on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.model_line.toggle(part);
                    this.sync_live_settings(cx);
                    cx.notify();
                }))
            })
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if key.modifiers.modified() {
                    return;
                }
                let to = match key.key.as_str() {
                    "left" => index.saturating_sub(1),
                    "right" => index + 1,
                    _ => return,
                };
                window.prevent_default();
                cx.stop_propagation();
                move_part(this, part, to, cx);
            }))
            .on_drag(part, |_, _, _, cx| cx.new(|_| Empty))
            .drag_over::<ModelLinePart>(move |s, source, _, _| {
                if *source == part {
                    s
                } else {
                    s.bg(t.c("control-on-tint")).border_color(t.c("control-on"))
                }
            })
            .on_drag_move::<ModelLinePart>(cx.listener(
                move |this, event: &DragMoveEvent<ModelLinePart>, _, cx| {
                    if event.bounds.contains(&event.event.position) {
                        let next = this.settings.model_line.moved(*event.drag(cx), index);
                        if drag.replace(Some(next)) != Some(next) {
                            cx.notify();
                        }
                    }
                },
            ))
            .on_drop(cx.listener(move |this, source: &ModelLinePart, _, cx| {
                drop_preview.set(None);
                move_part(this, *source, index, cx);
            }))
    }

    fn sample(&self, this: &Workbench, cx: &mut Context<Workbench>) -> Div {
        let t = this.theme;
        let saved = &this.settings.model_line;
        let mut line = saved.clone();
        if !cx.has_active_drag() {
            self.preview.set(None);
        } else if let Some(order) = self.preview.get() {
            line.order = order;
        }
        let mut button = row()
            .min_w_0()
            .max_w_full()
            .gap(px(4.))
            .px(px(8.))
            .py(px(5.))
            .rounded(px(7.))
            .bg(t.c("shell-card"))
            .text_color(t.c("shell-ink"))
            .child(agent_mark("claude-code", 14., t));
        for (i, part) in line.shown_parts().enumerate() {
            button = button.child(match part {
                ModelLinePart::Model => div()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child("Sonnet 5.5"),
                ModelLinePart::Effort => div().flex_none().text_color(t.c("text-secondary")).child(
                    if this.settings.effort_translated && t.zh {
                        "高"
                    } else {
                        "High"
                    },
                ),
                ModelLinePart::Source => {
                    let prefix = if i == 0 { "" } else { "· " };
                    let origin = line.source_text("OpenRouter", "Anthropic");
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(t.c("shell-muted"))
                        .child(format!("{prefix}{origin}"))
                }
            });
        }
        let focus = self.handles[ModelLinePart::Model as usize].clone();
        row()
            .flex_wrap()
            .min_w_0()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(t.c("bg-subtle"))
            .text_size(px(t.ui - 1.))
            .text_color(t.c("shell-muted"))
            .child(t.setting("conversation.modelLine.preview"))
            .child(button.child(icon("ArrowDown01Icon", 14., t.c("shell-muted"))))
            .when(*saved != ModelLine::default(), |el| {
                el.child(ghost_btn_small(
                    t,
                    "restore-model-line",
                    t.setting("conversation.modelLine.restore"),
                    cx,
                    move |this, window, cx| {
                        this.settings.model_line = ModelLine::default();
                        focus.focus(window, cx);
                        this.sync_live_settings(cx);
                        cx.notify();
                    },
                ))
            })
    }
}

pub(super) fn row_control(
    this: &Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let t = this.theme;
    let editor = window.use_keyed_state("model-line-editor", cx, |_, cx| Editor {
        handles: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
        preview: Rc::default(),
    });
    let editor = editor.read(cx).clone();
    let mut parts = row().flex_wrap().gap(px(6.));
    for (index, part) in this.settings.model_line.order.into_iter().enumerate() {
        parts = parts.child(editor.part(this, part, index, cx));
    }
    setting_block_row(
        t,
        ("conv-model-line", this.settings.row_state(), false),
        (
            t.setting("conversation.modelLine.name"),
            Some(t.setting("conversation.modelLine.description")),
        ),
        None,
        col()
            .gap(px(10.))
            .child(parts)
            .child(editor.sample(this, cx)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ModelLinePart::*;
    use serde_json::json;

    #[test]
    fn stored_parts_keep_order_and_never_lose_the_model() {
        let line: ModelLine = serde_json::from_value(json!({
            "order": [{"effort":null}, "source", "other", "source", "model"],
            "hidden": ["model", "effort", "effort", "other", {"source":null}],
            "source": "unknown"
        }))
        .unwrap();
        assert_eq!(line.shown_parts().collect::<Vec<_>>(), [Source, Model]);
        assert_eq!(
            serde_json::to_value(line).unwrap(),
            json!({
                "order": ["source", "model", "effort"],
                "hidden": ["effort"],
                "source": "nearest"
            })
        );
        assert_eq!(ModelLine::from(Value::Null), ModelLine::default());
    }

    #[test]
    fn drag_preview_does_not_commit_and_hidden_parts_keep_their_place() {
        let mut line = ModelLine::default();
        line.toggle(Model);
        assert_eq!(line, ModelLine::default());
        line.toggle(Source);
        let moved = line.moved(Source, 0);
        assert_eq!(line.order, [Model, Effort, Source]);
        line.order = moved;
        assert_eq!(line.shown_parts().collect::<Vec<_>>(), [Model, Effort]);
        line.toggle(Source);
        assert_eq!(
            line.shown_parts().collect::<Vec<_>>(),
            [Source, Model, Effort]
        );
        assert_eq!(line.moved(Source, 2), ModelLinePart::ALL);
        assert_eq!(line.moved(Effort, 3), line.order);
    }

    #[test]
    fn source_is_nearest_or_full_and_keeps_a_single_provider() {
        let mut line = ModelLine::default();
        assert_eq!(line.source_text("gateway", "upstream"), "upstream");
        line.source = ModelLineSource::Full;
        assert_eq!(
            line.source_text("gateway", "upstream"),
            "gateway · upstream"
        );
        assert_eq!(line.source_text("", "upstream"), "upstream");
        assert_eq!(line.source_text("gateway", ""), "gateway");
    }
}
