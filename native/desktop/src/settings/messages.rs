use crate::ui::Theme;

// The asset compiler validates literal keys and resolves the two locale files at build time.
static MESSAGES: &[(&str, &str, &str)] =
    include!(concat!(env!("OUT_DIR"), "/settings_messages.rs"));

impl Theme {
    pub(crate) fn setting(self, key: &str) -> &'static str {
        let idx = MESSAGES
            .binary_search_by_key(&key, |&(name, _, _)| name)
            .unwrap_or_else(|_| panic!("Unknown setting translation {key}"));
        let (_, en, zh) = MESSAGES[idx];
        self.tr(en, zh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_text_uses_the_current_language_including_plural_forms() {
        let mut t = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        assert!(MESSAGES.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert_eq!(t.setting("page.title"), "Settings");
        assert!(
            t.setting("page.resultsLine_one")
                .contains("setting matches")
        );
        t.zh = true;
        assert_eq!(t.setting("page.title"), "设置");
        assert_eq!(
            t.setting("page.resultsLine_one"),
            t.setting("page.resultsLine_other")
        );
    }
}
