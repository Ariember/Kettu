use super::*;
use crate::settings::controls::select_button;
use gpui::{
    Anchor, Bounds, FocusHandle, KeyDownEvent, MouseDownEvent, Pixels, ScrollHandle, Subscription,
    anchored, canvas, deferred, point,
};
use gpui_component::input::InputEvent;
use std::{cell::Cell, rc::Rc};

const MENU: &str = "agent-compact-picker";

#[derive(Clone)]
struct Target {
    button: usize,
    agent: String,
    model: Option<String>,
    kettu: bool,
    unit: String,
    min: u64,
    max: u64,
    steps: Vec<u64>,
    current: Option<u64>,
    other: Option<String>,
    auto: &'static str,
}

pub(in crate::settings) struct CompactPicker {
    pub(in crate::settings) input: Entity<InputState>,
    _watch: Subscription,
    owner: Option<FocusHandle>,
    bounds: Bounds<Pixels>,
    target: Target,
    selected: usize,
    scroll: ScrollHandle,
}

fn parse(unit: &str, raw: &str) -> Option<u64> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, ',' | '_'))
        .collect();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if unit == "percent" {
        let percent = cleaned.strip_suffix('%').unwrap_or(&cleaned);
        return digits(percent).then(|| percent.parse().ok()).flatten();
    }
    let (number, multiplier) = if let Some(s) = cleaned.strip_suffix(['K', 'k']) {
        (s, 1_000.)
    } else if let Some(s) = cleaned.strip_suffix(['M', 'm']) {
        (s, 1_000_000.)
    } else {
        (cleaned.as_str(), 1.)
    };
    if !digits(number)
        && !number
            .split_once('.')
            .is_some_and(|(a, b)| digits(a) && digits(b))
    {
        return None;
    }
    let value = number.parse::<f64>().ok()? * multiplier;
    value.is_finite().then(|| value.round() as u64)
}

struct Choice {
    title: String,
    value: Option<u64>,
    enabled: bool,
}

impl Target {
    fn choices(&self, t: Theme, query: &str) -> Vec<Choice> {
        let text = query.trim();
        let label = |value| format_compact_value(&self.unit, value);
        let auto = Choice {
            title: self.auto.into(),
            value: None,
            enabled: true,
        };
        if !text.is_empty() {
            if self.auto.to_lowercase().contains(&text.to_lowercase()) {
                return vec![auto];
            }
            return vec![
                match parse(&self.unit, text).filter(|v| (self.min..=self.max).contains(v)) {
                    Some(value) => Choice {
                        title: t
                            .setting("agents.autoCompact.use")
                            .replace("{{value}}", &label(value)),
                        value: Some(value),
                        enabled: true,
                    },
                    None => Choice {
                        title: t
                            .setting("agents.autoCompact.range")
                            .replace("{{min}}", &label(self.min))
                            .replace("{{max}}", &label(self.max)),
                        value: None,
                        enabled: false,
                    },
                },
            ];
        }
        let mut choices = vec![auto];
        let mut steps = self.steps.clone();
        if let Some(value) = self.current
            && !steps.contains(&value)
        {
            steps.push(value);
            steps.sort_unstable();
        }
        choices.extend(steps.into_iter().map(|step| Choice {
            title: label(step),
            value: Some(step),
            enabled: (self.min..=self.max).contains(&step),
        }));
        if let Some(text) = &self.other {
            choices.push(Choice {
                title: text.clone(),
                value: None,
                enabled: false,
            });
        }
        choices
    }
}

impl Workbench {
    fn open_compact_picker(
        &mut self,
        target: Target,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let placeholder = t.setting(if target.unit == "percent" {
            "agents.autoCompact.typePercent"
        } else {
            "agents.autoCompact.typeTokens"
        });
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .validate(|v, _| v.len() <= 64)
        });
        let watch = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if this.settings.open_menu != Some(MENU) || input.read(cx).is_composing() {
                    return;
                }
                let Some(editor) = &mut this.settings.compact_picker else {
                    return;
                };
                if &editor.input != input {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        editor.selected = 0;
                        editor.scroll.scroll_to_item(0);
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        let selected = editor.selected;
                        this.choose_compact_value(selected, window, cx);
                    }
                    _ => {}
                }
            },
        );
        let selected = target
            .choices(t, "")
            .iter()
            .position(|choice| choice.enabled && choice.value == target.current)
            .unwrap_or(0);
        let owner = window.focused(cx);
        let scroll = ScrollHandle::new();
        scroll.scroll_to_item(selected);
        self.settings.open_menu = Some(MENU);
        self.settings.compact_picker = Some(CompactPicker {
            input: input.clone(),
            _watch: watch,
            owner,
            bounds,
            target,
            selected,
            scroll,
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn choose_compact_value(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.open_menu != Some(MENU) {
            return;
        }
        let Some(editor) = &self.settings.compact_picker else {
            return;
        };
        if editor.input.read(cx).is_composing() {
            return;
        }
        let choices = editor
            .target
            .choices(self.theme, &editor.input.read(cx).value());
        let Some(choice) = choices.get(index).filter(|c| c.enabled) else {
            return;
        };
        if let Some(owner) = &editor.owner {
            owner.focus(window, cx);
        }
        let target = &editor.target;
        if target.current != choice.value || target.other.is_some() {
            if target.kettu {
                self.settings.antigravity_auto_compact = choice.value.map(|v| v as u8);
            } else {
                let agent = target.agent.clone();
                let model = target.model.clone();
                self.save_live_agent_auto_compact(&agent, model, choice.value, cx);
            }
        }
        self.settings.open_menu = None;
        self.settings.compact_picker = None;
        cx.notify();
    }
}

fn popup(t: Theme, editor: &CompactPicker, window: &Window, cx: &mut Context<Workbench>) -> Div {
    let bounds = editor.bounds;
    let viewport = window.viewport_size();
    let choices = editor.target.choices(t, &editor.input.read(cx).value());
    let count = choices.iter().filter(|c| c.enabled).count();
    let above = bounds.top() - px(14.);
    let below = viewport.height - bounds.bottom() - px(14.);
    let height = px((choices.len() as f32 * 34. + 56.) * t.ui_scale()).min(px(346.));
    let up = below < height && above > below;
    let available = if up { above } else { below };
    let list = col()
        .id("agent-compact-values")
        .overflow_y_scroll()
        .track_scroll(&editor.scroll)
        .max_h((available - px(52.)).clamp(px(42.), px(294.)));
    let mut list = list;
    for (i, choice) in choices.into_iter().enumerate() {
        let checked = choice.enabled
            && editor.target.other.is_none()
            && choice.value == editor.target.current;
        list = list.child(
            row()
                .id(("agent-compact-choice", i))
                .role(gpui::Role::Button)
                .aria_label(choice.title.clone())
                .aria_selected(checked)
                .min_h(px(32. * t.ui_scale()))
                .flex_shrink_0()
                .px(px(9.))
                .gap(px(8.))
                .rounded(px(7.))
                .text_size(px(t.ui))
                .text_color(t.c(if choice.enabled {
                    "shell-ink"
                } else {
                    "shell-muted"
                }))
                .when(choice.enabled, |el| {
                    el.cursor_pointer()
                        .when(editor.selected == i, |el| el.bg(t.c("shell-select")))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose_compact_value(i, window, cx)
                        }))
                })
                .child(div().min_w_0().flex_1().truncate().child(choice.title))
                .when(checked, |el| {
                    el.child(icon("Tick02Icon", 14., t.c("control-on")))
                }),
        );
    }
    let menu = col()
        .id("agent-compact-menu")
        .occlude()
        .w(px(240. * t.ui_scale()).min(viewport.width - px(16.)))
        .p(px(5.))
        .gap(px(4.))
        .rounded(px(10.))
        .bg(t.c("popover"))
        .shadow(crate::ui::elevated_card_shadow(t, t.c("shell-line-strong")))
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
            if !bounds.contains(&event.position) && this.settings.open_menu == Some(MENU) {
                this.settings.open_menu = None;
                this.settings.compact_picker = None;
                cx.notify();
            }
        }))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            let Some(editor) = &mut this.settings.compact_picker else {
                return;
            };
            if editor.input.read(cx).is_composing() {
                return;
            }
            match event.keystroke.key.as_str() {
                "down" if count > 0 => editor.selected = (editor.selected + 1) % count,
                "up" if count > 0 => editor.selected = (editor.selected + count - 1) % count,
                _ => return,
            }
            editor.scroll.scroll_to_item(editor.selected);
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
        }))
        .child(
            Input::new(&editor.input)
                .appearance(false)
                .bordered(false)
                .text_size(px(t.ui)),
        )
        .child(list);
    let (edge, origin, offset) = if up {
        (Anchor::TopRight, Anchor::BottomRight, -6.)
    } else {
        (Anchor::BottomRight, Anchor::TopRight, 6.)
    };
    div().absolute().child(
        deferred(
            anchored()
                .attach(bounds, edge)
                .anchor(origin)
                .offset(point(px(0.), px(offset)))
                .snap_to_window_with_margin(px(8.))
                .child(menu),
        )
        .with_priority(110),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn picker(
    this: &Workbench,
    agent: &AgentViewItem,
    model: Option<&str>,
    cfg: &LiveAutoCompactSettings,
    current: Option<u64>,
    other: Option<&str>,
    auto: &'static str,
    disabled: bool,
    idx: usize,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let editor = this.settings.compact_picker.as_ref().filter(|e| {
        this.settings.open_menu == Some(MENU)
            && e.target.agent == agent.id
            && e.target.button == idx
            && e.target.model.as_deref() == model
    });
    let opened = editor.is_some();
    let label = other
        .map(str::to_owned)
        .or_else(|| current.map(|v| format_compact_value(&cfg.unit, v)))
        .unwrap_or_else(|| auto.to_owned());
    let trigger = select_button(t, ("compact-trigger", idx), &label, opened)
        .min_w(px(104.))
        .max_w(px(218.))
        .child(div().truncate().child(label))
        .child(icon("ArrowDown01Icon", 13., t.c("shell-muted")));
    if disabled {
        return div().child(trigger.opacity(0.5).tab_stop(false).cursor_default());
    }
    let rect = Rc::new(Cell::new(Bounds::default()));
    let measured = rect.clone();
    let target = Target {
        button: idx,
        agent: agent.id.clone(),
        model: model.map(str::to_owned),
        kettu: agent.harness_id == "antigravity",
        unit: cfg.unit.clone(),
        min: cfg.min,
        max: cfg.max,
        steps: cfg.steps.clone(),
        current,
        other: other.map(str::to_owned),
        auto,
    };
    let key_rect = rect.clone();
    let key_target = target.clone();
    let button = trigger
        .relative()
        .child(
            canvas(
                move |bounds, _, _| {
                    measured.set(bounds);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            if opened {
                this.settings.open_menu = None;
                this.settings.compact_picker = None;
                cx.notify();
            } else {
                this.open_compact_picker(target.clone(), rect.get(), window, cx);
            }
        }))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            if !opened && matches!(event.keystroke.key.as_str(), "up" | "down") {
                this.open_compact_picker(key_target.clone(), key_rect.get(), window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        }));
    div()
        .child(button)
        .when_some(editor, |el, editor| el.child(popup(t, editor, window, cx)))
}

pub(super) fn model_picker(
    this: &Workbench,
    agent: &AgentViewItem,
    key: Option<&str>,
    idx: usize,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let key = key?;
    let extra = &this.live_settings.agents_extra;
    let LiveAutoCompactLoad::Ready(cfg) = extra.auto_compact.get(&agent.id)? else {
        return None;
    };
    let entry = cfg.models.as_ref()?.iter().find(|entry| entry.model == key);
    let auto = if cfg.all.is_some() || cfg.all_other.is_some() {
        this.theme
            .setting("agents.claudeSettings.compact.sameAsAll")
    } else {
        this.theme.setting("agents.claudeSettings.auto")
    };
    Some(picker(
        this,
        agent,
        Some(key),
        cfg,
        entry.and_then(|row| row.value),
        entry.and_then(|row| row.other.as_deref()),
        auto,
        extra.auto_compact_saving.is_some(),
        idx,
        window,
        cx,
    ))
}

// Match the modelSettings key used by Claude Code for hand-entered custom IDs.
pub(super) fn custom_key(harness: &str, model: &str) -> Option<String> {
    if harness != "claude-code" {
        return Some(model.to_owned());
    }
    let id = model
        .strip_suffix(']')
        .and_then(|s| s.split_once('['))
        .map_or(model, |(id, _)| id);
    let id = id
        .rsplit_once('-')
        .filter(|(_, suffix)| suffix.len() == 8 && suffix.bytes().all(|b| b.is_ascii_digit()))
        .map_or(id, |(id, _)| id)
        .to_lowercase();
    let opaque = |s: &str| s.len() == 10 && s.bytes().all(|b| b.is_ascii_digit());
    let synthetic = ["anthropic/magpie-", "mythos-magpie-", "claude-magpie-"]
        .iter()
        .any(|prefix| id.strip_prefix(*prefix).is_some_and(opaque))
        || id
            .strip_prefix("magpie-")
            .and_then(|s| s.split_once(".anthropic."))
            .is_some_and(|(number, model)| opaque(number) && !model.is_empty());
    (!synthetic && !id.is_empty()).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_claude_overrides_use_canonical_keys_and_skip_synthetic_aliases() {
        assert_eq!(
            custom_key("claude-code", "Claude-Sonnet-4-20250101[1m]").as_deref(),
            Some("claude-sonnet-4")
        );
        assert_eq!(
            custom_key("claude-code", "anthropic/magpie-1234567890"),
            None
        );
        assert_eq!(
            custom_key("claude-code", "magpie-1234567890.anthropic.foo"),
            None
        );
        assert_eq!(custom_key("other", "foo[1M]").as_deref(), Some("foo[1M]"));
    }

    #[test]
    fn typed_values_accept_token_shorthand_and_only_whole_percentages() {
        assert_eq!(parse("percent", " 85 % "), Some(85));
        assert_eq!(parse("percent", "85.1"), None);
        assert_eq!(parse("trigger", "272k"), Some(272_000));
        assert_eq!(parse("window", "1.5M"), Some(1_500_000));
        assert_eq!(parse("window", "128,001"), Some(128_001));
        assert_eq!(parse("window", "1e5"), None);
        assert_eq!(parse("window", "2.5.0M"), None);
    }
}
