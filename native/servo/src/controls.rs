use crate::protocol::{Choice, Command, Event, Picker};
use servo::{
    DeviceIntRect, EmbedderControl, EmbedderControlId, RgbColor, SelectElementOption,
    SelectElementOptionOrOptgroup,
};

#[derive(Default)]
pub(crate) struct Controls {
    ime: Option<EmbedderControlId>,
    serial: u64,
    picker: Option<EmbedderControl>,
}

fn bounds(rect: DeviceIntRect, scale: f32) -> [f32; 4] {
    [rect.min.x, rect.min.y, rect.width(), rect.height()].map(|n| n as f32 / scale)
}

fn choice(option: &SelectElementOption, group: &str) -> Choice {
    let label = if group.is_empty() {
        option.label.clone()
    } else {
        format!("{group} / {}", option.label)
    };
    Choice {
        id: option.id,
        label: label.chars().take(512).collect(),
        disabled: option.is_disabled,
    }
}

impl Controls {
    pub(crate) fn show(&mut self, control: EmbedderControl, scale: f32) -> Option<Event> {
        let id = self.serial.wrapping_add(1);
        let picker = match &control {
            EmbedderControl::InputMethod(input) => {
                self.ime = Some(input.id());
                return Some(Event::Ime(Some(bounds(input.position(), scale))));
            }
            EmbedderControl::ColorPicker(color) => {
                let rgb = color
                    .current_color()
                    .map_or([0; 3], |c| [c.red, c.green, c.blue]);
                Picker::Color {
                    id,
                    bounds: bounds(color.position(), scale),
                    rgb,
                }
            }
            EmbedderControl::SelectElement(element) => {
                let mut options = Vec::new();
                for item in element.options() {
                    match item {
                        SelectElementOptionOrOptgroup::Option(o) => options.push(choice(o, "")),
                        SelectElementOptionOrOptgroup::Optgroup {
                            label,
                            options: group,
                        } => {
                            options.extend(group.iter().map(|o| choice(o, label)));
                        }
                    }
                }
                Picker::Select {
                    id,
                    bounds: bounds(element.position(), scale),
                    options,
                    selected: element.selected_options(),
                    multiple: element.allow_select_multiple(),
                }
            }
            _ => return None,
        };
        self.picker = Some(control);
        self.serial = id;
        Some(Event::Picker(Some(picker)))
    }

    pub(crate) fn hide(&mut self, id: EmbedderControlId) -> Option<Event> {
        if self.ime == Some(id) {
            self.ime = None;
            return Some(Event::Ime(None));
        }
        self.picker
            .take_if(|current| current.id() == id)
            .map(|_| Event::Picker(None))
    }

    pub(crate) fn answer(&mut self, command: Command) -> Option<Event> {
        match command {
            Command::Select { id, selected } if id == self.serial => {
                let EmbedderControl::SelectElement(mut control) = self.picker.take()? else {
                    return None;
                };
                if let Some(selected) = selected {
                    control.select(selected);
                    control.submit();
                }
            }
            Command::Color { id, rgb } if id == self.serial => {
                let EmbedderControl::ColorPicker(mut control) = self.picker.take()? else {
                    return None;
                };
                if let Some([red, green, blue]) = rgb {
                    control.select(Some(RgbColor { red, green, blue }));
                    control.submit();
                }
            }
            _ => return None,
        }
        Some(Event::Picker(None))
    }
}

pub(crate) fn cursor(cursor: servo::Cursor) -> String {
    let mut css = String::new();
    for letter in format!("{cursor:?}").chars() {
        if letter.is_ascii_uppercase() && !css.is_empty() {
            css.push('-');
        }
        css.push(letter.to_ascii_lowercase());
    }
    css
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reports_logical_bounds_and_css_cursor_names() {
        let rect = DeviceIntRect::from_origin_and_size(
            servo::DeviceIntPoint::new(30, 15),
            servo::DeviceIntSize::new(120, 24),
        );
        assert_eq!(bounds(rect, 1.5), [20., 10., 80., 16.]);
        assert_eq!(cursor(servo::Cursor::NwseResize), "nwse-resize");
    }
}
