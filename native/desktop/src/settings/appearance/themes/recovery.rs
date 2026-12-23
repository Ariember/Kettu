//! Recovery is session-only until the user elects to keep the built-in theme.
//! Entering it must work even while a host request or asset decode is pending.
use super::*;
use crate::{
    settings::controls::{primary_btn, secondary_btn},
    ui::test_target,
};
use gpui::{HighlightStyle, KeyDownEvent, Keystroke, SharedString, StyledText};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Reason {
    Flag,
    Shortcut,
}

#[derive(Default)]
pub(super) struct Recovery {
    pub(super) reason: Option<Reason>,
    pub(super) leaving: bool,
    preview: Option<Package>,
}

impl Settings {
    pub(crate) fn launch_safe_theme(&mut self) {
        self.appearance.themes.recovery.reason = Some(Reason::Flag);
    }
}

fn shortcut(stroke: &Keystroke, mac: bool) -> bool {
    let m = stroke.modifiers;
    m.alt
        && m.shift
        && m.platform == mac
        && m.control != mac
        && stroke.key.eq_ignore_ascii_case("t")
}

fn shortcut_allowed(recording: bool, stroke: &Keystroke, mac: bool) -> bool {
    !recording && shortcut(stroke, mac)
}

impl NativeThemes {
    fn recover(&mut self, preview: bool) {
        let current = std::mem::take(&mut self.active);
        self.recovery = Recovery {
            reason: Some(Reason::Shortcut),
            preview: preview.then_some(current),
            leaving: false,
        };
        self.manager = Default::default();
        self.dialog = None;
        self.error = None;
        paint::install(&self.active);
    }

    fn restore_preview(&mut self, keep: bool) {
        let saved = std::mem::take(&mut self.recovery).preview;
        self.active = if keep {
            Package::default()
        } else {
            saved.unwrap_or_default()
        };
        paint::install(&self.active);
    }
}

impl Workbench {
    pub(crate) fn recover_theme_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_remote_workspace()
            || !shortcut_allowed(
                self.settings.recording_shortcut(),
                &event.keystroke,
                cfg!(target_os = "macos"),
            )
        {
            return false;
        }
        window.prevent_default();
        cx.stop_propagation();
        let state = &mut self.settings.appearance.themes;
        if !event.is_held && state.recovery.reason.is_none() {
            state.recover(self.live.is_none());
            self.apply_color_mode(window, cx);
            self.apply_window_appearance(window, cx);
            self.refresh_native_themes(cx);
            cx.notify();
        }
        true
    }

    fn exit_safe_theme(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.settings.appearance.themes;
        if state.recovery.reason.is_none() || state.pending.is_some() {
            return;
        }
        if self.live.is_some() {
            if state.active.manifest.safe_mode.is_none() {
                self.refresh_native_themes(cx);
                return;
            }
            state.recovery.leaving = true;
            self.send_theme_action(json!({"action":"themeExitSafeMode","keepBuiltin":keep}), cx);
            return;
        }
        state.restore_preview(keep);
        if keep {
            self.settings.color_theme = "kettu".to_owned();
        }
        self.apply_color_mode(window, cx);
        self.apply_window_appearance(window, cx);
        cx.notify();
    }

    pub(crate) fn theme_recovery_banner(
        &self,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<(Stateful<Div>, f32)> {
        let state = &self.settings.appearance.themes;
        let reason = state.recovery.reason?;
        if self.is_remote_workspace() || self.onboarding.is_some() {
            return None;
        }
        Some(paint::always_protected(|| {
            let t = self.theme;
            let title = t.setting("common:themeRecovery.title");
            let message = match reason {
                Reason::Flag => t.setting("common:themeRecovery.flagMessage"),
                Reason::Shortcut => t.setting("common:themeRecovery.shortcutMessage"),
            };
            let restore = t.setting("common:themeRecovery.restoreTheme");
            let keep = t.setting("common:themeRecovery.keepBuiltin");
            let busy = state.pending.is_some();
            let retry = !busy && self.live.is_some() && state.active.manifest.safe_mode.is_none();
            let text: SharedString = format!("{title} {message}").into();
            let height = banner_height(window, width, t.ui, title, &text, restore, keep);
            let mut buttons = row().flex_shrink_0().gap(px(8.));
            if retry {
                buttons = buttons.child(primary_btn(
                    t,
                    "theme-recover-retry",
                    t.tr("Retry", "重试"),
                    None,
                    cx,
                    |this, _, cx| this.refresh_native_themes(cx),
                ));
            } else {
                let restore_button = secondary_btn(
                    t,
                    "theme-recover-restore",
                    restore,
                    None,
                    cx,
                    |this, window, cx| this.exit_safe_theme(false, window, cx),
                )
                .px(px(11.));
                let keep_button = primary_btn(
                    t,
                    "theme-recover-keep",
                    keep,
                    None,
                    cx,
                    |this, window, cx| this.exit_safe_theme(true, window, cx),
                )
                .px(px(11.));
                buttons = buttons
                    .when(busy, |el| el.opacity(0.5))
                    .child(test_target(row(), "theme-recover-restore").child(restore_button))
                    .child(test_target(row(), "theme-recover-keep").child(keep_button));
            }
            let style = HighlightStyle {
                color: Some(t.c("text-primary")),
                font_weight: Some(FontWeight::MEDIUM),
                ..Default::default()
            };
            let banner = row()
                .id("theme-recovery-banner")
                .role(Role::Status)
                .aria_label(text.clone())
                .occlude()
                .flex_shrink_0()
                .font_family("Inter")
                .w_full()
                .h(px(height))
                .gap(px(8.))
                .justify_between()
                .px(px(16.))
                .py(px(8.))
                .border_b_1()
                .border_color(t.c("border-default"))
                .bg(t.c("warning-tint"))
                .text_color(t.c("text-secondary"))
                .text_size(px(t.ui - 1.))
                .line_height(px(t.ui + 3.))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(StyledText::new(text).with_highlights([(0..title.len(), style)])),
                )
                .child(buttons);
            (banner, height)
        }))
    }
}

// Fit the native frame below the banner. Shape translated, scaled labels with
// the same font runs as the view so narrow windows reserve every wrapped line.
fn banner_height(
    window: &Window,
    width: f32,
    ui: f32,
    title: &str,
    text: &SharedString,
    restore: &'static str,
    keep: &'static str,
) -> f32 {
    let system = window.text_system();
    let run = |len, weight| {
        let mut style = window.text_style().to_run(len);
        style.font = gpui::font("Inter");
        style.font.weight = weight;
        style
    };
    let buttons = [restore, keep]
        .into_iter()
        .map(|label| {
            system
                .shape_line(
                    label.into(),
                    px(ui),
                    &[run(label.len(), FontWeight::MEDIUM)],
                    None,
                )
                .width
                .as_f32()
                .ceil()
                + 22.
        })
        .sum::<f32>();
    let available = (width - 32. - 16. - buttons).max(1.);
    let runs = [
        run(title.len(), FontWeight::MEDIUM),
        run(text.len() - title.len(), FontWeight::NORMAL),
    ];
    let lines = system
        .shape_text(text.clone(), px(ui - 1.), &runs, Some(px(available)), None)
        .map(|lines| {
            lines
                .iter()
                .map(|line| line.wrap_boundaries().len() + 1)
                .sum::<usize>()
        })
        .unwrap_or(3);
    17. + (28_f32).max((ui + 3.) * lines as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_platform_shortcut_is_required() {
        for (binding, mac, expected) in [
            ("ctrl-alt-shift-t", false, true),
            ("cmd-alt-shift-t", true, true),
            ("cmd-alt-shift-t", false, false),
            ("ctrl-alt-shift-t", true, false),
            ("ctrl-cmd-alt-shift-t", false, false),
            ("ctrl-shift-t", false, false),
            ("ctrl-alt-t", false, false),
            ("ctrl-alt-shift-r", false, false),
        ] {
            assert_eq!(
                shortcut(&Keystroke::parse(binding).unwrap(), mac),
                expected,
                "{binding}"
            );
            assert_eq!(
                shortcut_allowed(false, &Keystroke::parse(binding).unwrap(), mac),
                expected,
                "not recording: {binding}"
            );
            assert!(
                !shortcut_allowed(true, &Keystroke::parse(binding).unwrap(), mac),
                "recording suppresses: {binding}"
            );
        }
    }

    #[test]
    fn recovery_strips_assets_and_pinned_mode_even_from_old_hosts() {
        let package = Package::start(json!({
            "generation": 4, "assetCount": 2, "chosen":"custom",
            "installed":[{"id":"kettu","tweaked":true}],
            "safeMode":"flag", "name":"Unsafe", "pinned":"dark",
            "light":{"colors":{"text-primary":1}}, "fonts":{"ui":"unknown"}
        }))
        .unwrap();
        assert_eq!(package.manifest.name, "Kettu");
        assert_eq!(package.manifest.asset_count, 0);
        assert_eq!(package.manifest.safe_mode, Some(Reason::Flag));
        assert!(package.manifest.pinned.is_none());
        assert!(package.manifest.light.colors.is_empty());
        assert!(package.manifest.fonts.ui.is_none());
        paint::install(&package);
        assert!(!custom());
    }

    #[test]
    fn shortcut_clears_palette_and_can_restore_or_keep_builtin_without_a_host() {
        let mut state = NativeThemes::default();
        state.active.manifest.chosen = "custom".into();
        state.active.manifest.name = "A theme".into();
        paint::install(&state.active);
        assert!(custom());
        state.recover(true);
        assert!(!custom());
        state.restore_preview(false);
        assert!(custom());
        assert_eq!(state.active.manifest.name, "A theme");
        state.recover(true);
        state.restore_preview(true);
        assert!(!custom());
        assert!(state.recovery.reason.is_none());
    }
}
