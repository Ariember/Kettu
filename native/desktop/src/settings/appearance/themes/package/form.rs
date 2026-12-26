use super::*;
use gpui::{Entity, Subscription};
use gpui_component::input::{InputEvent, InputState};

pub(super) struct Text {
    pub(super) input: Entity<InputState>,
    _watch: Subscription,
}

impl Text {
    fn new(
        value: &str,
        placeholder: &'static str,
        limit: usize,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(value.to_owned())
                .placeholder(placeholder)
                .validate(move |value, _| value.encode_utf16().count() <= limit)
        });
        let watch = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                if let Some(dialog) = this.settings.appearance.themes.dialog.as_mut() {
                    dialog.error = None;
                }
                cx.notify();
            }
        });
        Self {
            input,
            _watch: watch,
        }
    }

    pub(super) fn value(&self, cx: &gpui::App) -> String {
        self.input.read(cx).value().trim().to_owned()
    }

    pub(super) fn editing(&self, cx: &gpui::App) -> bool {
        self.input.read(cx).is_composing()
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut Context<Workbench>) {
        self.input.update(cx, |state, cx| state.focus(window, cx))
    }
}

pub(super) struct Editor {
    pub(super) format: Format,
    pub(super) name: Text,
    pub(super) author: Text,
    pub(super) version: Text,
    pub(super) license: Text,
    pub(super) description: Text,
}

pub(super) fn valid_version(version: &str) -> bool {
    if version.is_empty() {
        return true;
    }
    let suffix = |v: &str| {
        !v.is_empty()
            && v.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.'))
    };
    let base = match version.split_once('+') {
        Some((base, extra)) if suffix(extra) => base,
        Some(_) => return false,
        None => version,
    };
    let base = match base.split_once('-') {
        Some((base, extra)) if suffix(extra) => base,
        Some(_) => return false,
        None => base,
    };
    base.split('.').count() == 3
        && base
            .split('.')
            .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
}

impl Editor {
    pub(super) fn new(
        t: Theme,
        entry: &wire::Entry,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let mut name = if entry.id == "kettu" {
            "My Kettu Theme".into()
        } else {
            format!("{} Custom", entry.name)
        };
        while name.encode_utf16().count() > 64 {
            name.pop();
        }
        Self {
            format: Format::Folder,
            name: Text::new(&name, "", 64, window, cx),
            author: Text::new(
                entry.author.as_deref().unwrap_or_default(),
                t.setting("marketplace:themes.tweaks.saveDialog.authorPlaceholder"),
                100,
                window,
                cx,
            ),
            version: Text::new(
                entry.version.as_deref().unwrap_or("1.0.0"),
                "",
                32,
                window,
                cx,
            ),
            license: Text::new(
                entry.license.as_deref().unwrap_or("MIT"),
                "",
                64,
                window,
                cx,
            ),
            description: Text::new(
                entry.description.as_deref().unwrap_or_default(),
                t.setting("marketplace:themes.tweaks.saveDialog.descriptionPlaceholder"),
                280,
                window,
                cx,
            ),
        }
    }

    pub(super) fn editing(&self, cx: &gpui::App) -> bool {
        [
            &self.name,
            &self.author,
            &self.version,
            &self.license,
            &self.description,
        ]
        .iter()
        .any(|v| v.editing(cx))
    }

    pub(super) fn issue(&self, cx: &gpui::App) -> Option<&'static str> {
        let name = self.name.value(cx);
        if name.is_empty() || name.chars().any(char::is_control) {
            Some("marketplace:themes.tweaks.saveDialog.nameInvalid")
        } else if name.eq_ignore_ascii_case("kettu") {
            Some("appearance.theme.errors.reserved-name")
        } else if !valid_version(&self.version.value(cx)) {
            Some("marketplace:themes.tweaks.saveDialog.versionInvalid")
        } else {
            None
        }
    }

    pub(super) fn prepare(&self, id: &str, cx: &gpui::App) -> Option<Value> {
        if self.editing(cx) || self.issue(cx).is_some() {
            return None;
        }
        let mut metadata = json!({"name":self.name.value(cx)});
        for (key, field) in [
            ("author", &self.author),
            ("version", &self.version),
            ("license", &self.license),
            ("description", &self.description),
        ] {
            let value = field.value(cx);
            if !value.is_empty() {
                metadata[key] = json!(value)
            }
        }
        Some(
            json!({"action":"themePackagePrepare","id":id,"metadata":metadata,"format":self.format.key(),"confirmed":true}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn optional_version_follows_host_field_grammar() {
        for version in ["", "0.0.1", "1.4.3-rc.2+build.9"] {
            assert!(valid_version(version));
        }
        for version in [
            "alpha",
            "1.2",
            "0.1.a",
            "1.2.3-",
            "v1.2.3",
            "1.2.3+build+more",
        ] {
            assert!(!valid_version(version));
        }
    }
}
