//! GPUI input state belongs to one installed theme, variant and generation.
//! A completed action invalidates all old controls when its manifest arrives.
use super::*;
use gpui::{App, Entity, RenderOnce, Subscription, WeakEntity};
use gpui_component::{
    IndexPath,
    searchable_list::{SearchableListItem, SearchableVec},
    select::{Select, SelectEvent, SelectState},
    slider::{Slider, SliderEvent, SliderState, SliderValue},
};

pub(super) struct Binding {
    pub key: SharedString,
    pub title: SharedString,
    pub locked: bool,
    pub view: WeakEntity<Workbench>,
    generation: u64,
    command: Value,
}

impl Binding {
    pub(super) fn new(
        state: &NativeThemes,
        name: &str,
        title: &str,
        command: Value,
        cx: &Context<Workbench>,
    ) -> Self {
        let generation = state.active.manifest.generation;
        let key = format!(
            "theme-{}-{}-{}-{generation}-{}-{name}",
            command["id"],
            command["mode"],
            command["region"],
            state.error.is_some()
        );
        Self {
            key: key.into(),
            title: title.to_owned().into(),
            locked: state.locked(),
            view: cx.weak_entity(),
            generation,
            command,
        }
    }
    pub(super) fn send(&self, value: Value, cx: &mut App) {
        let _ = self.view.update(cx, |this, cx| {
            let state = &this.settings.appearance.themes;
            if state.locked()
                || state.active.manifest.generation != self.generation
                || state.manager.configure.as_deref() != self.command["id"].as_str()
                || this.page != Page::Marketplace
            {
                return;
            }
            let mut command = self.command.clone();
            command["value"] = value;
            this.send_theme_action(command, cx);
        });
    }
}

impl SearchableListItem for Choice {
    type Value = String;
    fn title(&self) -> SharedString {
        self.label.clone().into()
    }
    fn value(&self) -> &Self::Value {
        &self.value
    }
}

#[derive(IntoElement)]
pub(super) struct Selector {
    pub binding: Binding,
    pub choices: Vec<Choice>,
    pub current: String,
}

struct SelectControls {
    state: Entity<SelectState<SearchableVec<Choice>>>,
    _subscription: Subscription,
}

impl RenderOnce for Selector {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            binding,
            choices,
            current,
        } = self;
        let title = binding.title.clone();
        let locked = binding.locked;
        #[cfg(feature = "visual-tests")]
        let field = binding.command["field"].as_str().map(str::to_owned);
        let controls = window.use_keyed_state(binding.key.clone(), cx, |window, cx| {
            let index = choices.iter().position(|c| c.value == current).unwrap_or(0);
            let searchable = choices.len() > 8;
            let state = cx.new(|cx| {
                SelectState::new(
                    SearchableVec::new(choices),
                    Some(IndexPath::new(index)),
                    window,
                    cx,
                )
                .searchable(searchable)
            });
            let subscription = cx.subscribe(&state, move |_: &mut SelectControls, _, event, cx| {
                if let SelectEvent::Confirm(Some(value)) = event
                    && value != &current
                {
                    binding.send(
                        if value.is_empty() {
                            Value::Null
                        } else {
                            json!(value)
                        },
                        cx,
                    )
                }
            });
            SelectControls {
                state,
                _subscription: subscription,
            }
        });
        let slot = div().w(px(198.)).max_w_full();
        #[cfg(feature = "visual-tests")]
        let slot =
            crate::ui::test_target(slot, &format!("theme-select-{}", field.unwrap_or_default()));
        slot.child(
            Select::new(&controls.read(cx).state)
                .disabled(locked)
                .accessibility_label(title),
        )
    }
}

fn precise(value: f64) -> f64 {
    (value * 1_000_000.).round() / 1_000_000.
}
fn formatted(value: f64, max: f64, unit: &str) -> String {
    let factor = if unit == "%" && max <= 1. { 100. } else { 1. };
    format!("{}{unit}", (value * factor * 10000.).round() / 10000.)
}

#[derive(IntoElement)]
pub(super) struct Range {
    pub binding: Binding,
    pub limits: (f64, f64, f64),
    pub current: f64,
    pub unit: String,
}

struct RangeControls {
    state: Entity<SliderState>,
    _subscription: Subscription,
}

impl RenderOnce for Range {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            binding,
            limits: (min, max, step),
            current,
            unit,
        } = self;
        let title = binding.title.clone();
        let locked = binding.locked;
        let controls = window.use_keyed_state(binding.key.clone(), cx, |_, cx| {
            let state = cx.new(|_| {
                SliderState::new()
                    .min(min as f32)
                    .max(max as f32)
                    .step(step as f32)
                    .default_value(current as f32)
            });
            let subscription = cx.subscribe(&state, move |_: &mut RangeControls, _, event, cx| {
                if let SliderEvent::Release(SliderValue::Single(raw)) = event {
                    let changed = precise(f64::from(*raw)).clamp(min, max);
                    if precise(current) != changed {
                        binding.send(json!(changed), cx);
                    }
                }
                cx.notify()
            });
            RangeControls {
                state,
                _subscription: subscription,
            }
        });
        let slider = &controls.read(cx).state;
        let value = match slider.read(cx).value() {
            SliderValue::Single(v) => precise(f64::from(v)),
            _ => current,
        };
        row()
            .gap(px(10.))
            .w(px(198.))
            .max_w_full()
            .child(
                div().flex_1().min_w_0().child(
                    Slider::new(slider)
                        .horizontal()
                        .disabled(locked)
                        .accessibility_label(title),
                ),
            )
            .child(
                div()
                    .min_w(px(42.))
                    .text_right()
                    .text_size(px(12.))
                    .child(formatted(value, max, &unit)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fractional_theme_options_show_percentages_and_step_without_drift() {
        assert_eq!(precise(f64::from(0.55_f32 + 0.05_f32)), 0.6);
        assert_eq!(formatted(0.55, 0.95, "%"), "55%");
        assert_eq!(formatted(42., 100., "%"), "42%");
        assert_eq!(formatted(12., 64., "px"), "12px");
    }
}
