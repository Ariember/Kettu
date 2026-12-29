//! The five independently editable notification sounds from @shared/notification-sounds.
use std::ops::{Index, IndexMut};

use serde::{Deserialize, Serialize};

use crate::ui::Theme;

/// Applies only to in-window attention notices, never ordinary action feedback.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum ToastDuration {
    #[default]
    #[serde(rename = "6s")]
    Six,
    #[serde(rename = "15s")]
    Fifteen,
    #[serde(rename = "30s")]
    Thirty,
    #[serde(rename = "manual")]
    Manual,
}

impl ToastDuration {
    pub(crate) const ALL: [Self; 4] = [Self::Six, Self::Fifteen, Self::Thirty, Self::Manual];

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Six => t.setting("notifications.toastDuration.6s"),
            Self::Fifteen => t.setting("notifications.toastDuration.15s"),
            Self::Thirty => t.setting("notifications.toastDuration.30s"),
            Self::Manual => t.setting("notifications.toastDuration.manual"),
        }
    }

    pub(crate) fn timeout(self) -> Option<std::time::Duration> {
        let seconds = match self {
            Self::Six => 6,
            Self::Fifteen => 15,
            Self::Thirty => 30,
            Self::Manual => return None,
        };
        Some(std::time::Duration::from_secs(seconds))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Preset {
    Glass,
    Pop,
    Tink,
    Chime,
    Basso,
    None,
}

impl Preset {
    pub(crate) const ALL: [Self; 6] = [
        Self::Glass,
        Self::Pop,
        Self::Tink,
        Self::Chime,
        Self::Basso,
        Self::None,
    ];

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Glass => t.setting("notifications.sound.presets.glass"),
            Self::Pop => t.setting("notifications.sound.presets.pop"),
            Self::Tink => t.setting("notifications.sound.presets.tink"),
            Self::Chime => t.setting("notifications.sound.presets.chime"),
            Self::Basso => t.setting("notifications.sound.presets.basso"),
            Self::None => t.setting("notifications.sound.presets.none"),
        }
    }

    pub(crate) fn duration_ms(self) -> u64 {
        match self {
            Self::Glass => 320,
            Self::Pop => 155,
            Self::Tink => 215,
            Self::Chime => 340,
            Self::Basso => 295,
            Self::None => 0,
        }
    }

    pub(crate) fn samples(self) -> Option<&'static [u8]> {
        Some(match self {
            Self::Glass => include_bytes!(concat!(env!("OUT_DIR"), "/glass.wav")),
            Self::Pop => include_bytes!(concat!(env!("OUT_DIR"), "/pop.wav")),
            Self::Tink => include_bytes!(concat!(env!("OUT_DIR"), "/tink.wav")),
            Self::Chime => include_bytes!(concat!(env!("OUT_DIR"), "/chime.wav")),
            Self::Basso => include_bytes!(concat!(env!("OUT_DIR"), "/basso.wav")),
            Self::None => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Scenario {
    Approval,
    TurnEnded,
    Bot,
    Subtask,
    Error,
}

impl Scenario {
    pub(crate) const ALL: [Self; 5] = [
        Self::Approval,
        Self::TurnEnded,
        Self::Bot,
        Self::Subtask,
        Self::Error,
    ];

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Approval => t.setting("notifications.sound.scenarios.approval"),
            Self::TurnEnded => t.setting("notifications.sound.scenarios.turnEnded"),
            Self::Bot => t.setting("notifications.sound.scenarios.bot"),
            Self::Subtask => t.setting("notifications.sound.scenarios.subtask"),
            Self::Error => t.setting("notifications.sound.scenarios.error"),
        }
    }

    pub(crate) fn description(self, t: Theme) -> &'static str {
        match self {
            Self::Approval => t.setting("notifications.sound.scenarioDescriptions.approval"),
            Self::TurnEnded => t.setting("notifications.sound.scenarioDescriptions.turnEnded"),
            Self::Bot => t.setting("notifications.sound.scenarioDescriptions.bot"),
            Self::Subtask => t.setting("notifications.sound.scenarioDescriptions.subtask"),
            Self::Error => t.setting("notifications.sound.scenarioDescriptions.error"),
        }
    }

    pub(crate) fn row_id(self) -> &'static str {
        match self {
            Self::Approval => "notify-sound-row-approval",
            Self::TurnEnded => "notify-sound-row-turn-ended",
            Self::Bot => "notify-sound-row-bot",
            Self::Subtask => "notify-sound-row-subtask",
            Self::Error => "notify-sound-row-error",
        }
    }

    pub(crate) fn menu_option_id(self) -> &'static str {
        match self {
            Self::Approval => "notify-sound-approval-opt",
            Self::TurnEnded => "notify-sound-turn-ended-opt",
            Self::Bot => "notify-sound-bot-opt",
            Self::Subtask => "notify-sound-subtask-opt",
            Self::Error => "notify-sound-error-opt",
        }
    }

    pub(crate) fn menu(self) -> &'static str {
        match self {
            Self::Approval => "notify-sound-approval",
            Self::TurnEnded => "notify-sound-turn-ended",
            Self::Bot => "notify-sound-bot",
            Self::Subtask => "notify-sound-subtask",
            Self::Error => "notify-sound-error",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Sounds {
    approval: Preset,
    turn_ended: Preset,
    bot: Preset,
    subtask: Preset,
    error: Preset,
}

impl Sounds {
    /// Picks the approval preset first (matching the Settings preview card),
    /// or the first unmuted scenario preset if approval is muted.
    pub(crate) fn first_playable(&self) -> Option<(Scenario, Preset)> {
        Scenario::ALL.into_iter().find_map(|scenario| {
            let preset = self[scenario];
            (preset != Preset::None).then_some((scenario, preset))
        })
    }
}

impl Default for Sounds {
    fn default() -> Self {
        Self {
            approval: Preset::Glass,
            turn_ended: Preset::Pop,
            bot: Preset::Tink,
            subtask: Preset::None,
            error: Preset::Basso,
        }
    }
}

impl Index<Scenario> for Sounds {
    type Output = Preset;

    fn index(&self, scenario: Scenario) -> &Self::Output {
        match scenario {
            Scenario::Approval => &self.approval,
            Scenario::TurnEnded => &self.turn_ended,
            Scenario::Bot => &self.bot,
            Scenario::Subtask => &self.subtask,
            Scenario::Error => &self.error,
        }
    }
}

impl IndexMut<Scenario> for Sounds {
    fn index_mut(&mut self, scenario: Scenario) -> &mut Self::Output {
        match scenario {
            Scenario::Approval => &mut self.approval,
            Scenario::TurnEnded => &mut self.turn_ended,
            Scenario::Bot => &mut self.bot,
            Scenario::Subtask => &mut self.subtask,
            Scenario::Error => &mut self.error,
        }
    }
}

/// Transient result shown beside the test button. Dropping the page cancels
/// the check mark timer and prevents a late response from replacing a new test.
pub(crate) enum TestNotification {
    Unavailable,
    Sent { _timer: gpui::Task<()> },
}

impl TestNotification {
    pub(crate) fn sent(&self) -> bool {
        matches!(self, Self::Sent { .. })
    }
}

pub(crate) struct Preview {
    pub(crate) scenario: Scenario,
    pub(crate) preset: Preset,
    pub(crate) sequence: u64,
    pub(crate) source: Option<std::sync::Arc<[u8]>>,
    pub(crate) _timer: gpui::Task<()>,
}

impl Preview {
    pub(crate) fn current(&self, settings: &super::Settings) -> bool {
        settings.showing_sound(self.scenario, self.preset)
            && match (&self.source, settings.theme_sound(self.scenario)) {
                (Some(playing), Some(selected)) => std::sync::Arc::ptr_eq(playing, &selected),
                (None, None) => true,
                _ => false,
            }
    }
}

impl super::Settings {
    pub(crate) fn showing_sound(&self, scenario: Scenario, preset: Preset) -> bool {
        self.section == super::SectionId::Notifications
            && self.search_text.trim().is_empty()
            && self.notify_sound
            && preset != Preset::None
            && self.notify_sounds[scenario] == preset
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn notice_presets_include_a_manual_option_without_a_timeout() {
        assert_eq!(ToastDuration::default(), ToastDuration::Six);
        for (duration, key, seconds) in [
            (ToastDuration::Six, "6s", Some(6)),
            (ToastDuration::Fifteen, "15s", Some(15)),
            (ToastDuration::Thirty, "30s", Some(30)),
            (ToastDuration::Manual, "manual", None),
        ] {
            assert_eq!(serde_json::to_value(duration).unwrap(), json!(key));
            assert_eq!(
                serde_json::from_value::<ToastDuration>(json!(key)).unwrap(),
                duration
            );
            assert_eq!(duration.timeout().map(|d| d.as_secs()), seconds);
        }
        assert!(serde_json::from_value::<ToastDuration>(json!("0s")).is_err());
    }

    #[test]
    fn partial_legacy_map_uses_scenario_defaults_and_rejects_invalid_tones() {
        let legacy: Sounds = serde_json::from_value(json!({"approval": "none"})).unwrap();
        assert_eq!(
            serde_json::to_value(legacy).unwrap(),
            json!({"approval":"none","turnEnded":"pop","bot":"tink","subtask":"none","error":"basso"})
        );
        assert!(serde_json::from_value::<Sounds>(json!({"bot": "bad"})).is_err());
    }

    #[test]
    fn searching_leaving_or_replacing_a_preset_invalidates_its_preview() {
        use super::super::{SectionId, Settings};
        let mut settings = Settings {
            section: SectionId::Notifications,
            notify_sound: true,
            ..Settings::default()
        };
        let valid = |s: &Settings| s.showing_sound(Scenario::Approval, Preset::Glass);
        assert!(valid(&settings));
        settings.search_text = " bot ".into();
        assert!(!valid(&settings));
        settings.search_text.clear();
        settings.notify_sounds[Scenario::TurnEnded] = Preset::Tink;
        assert!(valid(&settings));
        settings.notify_sounds[Scenario::Approval] = Preset::Tink;
        assert!(!valid(&settings));
        settings.notify_sounds[Scenario::Approval] = Preset::None;
        assert!(!settings.showing_sound(Scenario::Approval, Preset::None));
        settings.notify_sounds[Scenario::Approval] = Preset::Glass;
        settings.notify_sound = false;
        assert!(!valid(&settings));
        settings.notify_sound = true;
        settings.section = SectionId::General;
        assert!(!valid(&settings));
    }

    #[test]
    fn each_playable_preset_contains_a_distinct_complete_wave() {
        let waves: Vec<_> = Preset::ALL
            .into_iter()
            .filter_map(Preset::samples)
            .collect();
        assert_eq!(waves.len(), 5);
        assert!(Preset::None.samples().is_none());
        for (i, wave) in waves.iter().enumerate() {
            assert_eq!(&wave[..4], b"RIFF");
            assert_eq!(&wave[8..12], b"WAVE");
            assert_eq!(u32::from_le_bytes(wave[24..28].try_into().unwrap()), 44_100);
            assert_eq!(
                u32::from_le_bytes(wave[40..44].try_into().unwrap()) as usize + 44,
                wave.len()
            );
            assert!(wave[44..].iter().any(|sample| *sample != 0));
            assert!(!waves[..i].contains(wave));
        }
    }

    #[test]
    fn preset_durations_and_first_playable_match_shared_contract() {
        assert_eq!(Preset::Glass.duration_ms(), 320);
        assert_eq!(Preset::Pop.duration_ms(), 155);
        assert_eq!(Preset::Tink.duration_ms(), 215);
        assert_eq!(Preset::Chime.duration_ms(), 340);
        assert_eq!(Preset::Basso.duration_ms(), 295);
        assert_eq!(Preset::None.duration_ms(), 0);

        let mut sounds = Sounds::default();
        assert_eq!(
            sounds.first_playable(),
            Some((Scenario::Approval, Preset::Glass))
        );
        sounds[Scenario::Approval] = Preset::None;
        assert_eq!(
            sounds.first_playable(),
            Some((Scenario::TurnEnded, Preset::Pop))
        );
        for scenario in Scenario::ALL {
            sounds[scenario] = Preset::None;
        }
        assert_eq!(sounds.first_playable(), None);

        let mut row_ids = std::collections::HashSet::new();
        let mut opt_ids = std::collections::HashSet::new();
        for scenario in Scenario::ALL {
            assert_ne!(scenario.row_id(), scenario.menu());
            assert!(row_ids.insert(scenario.row_id()));
            assert!(opt_ids.insert(scenario.menu_option_id()));
        }
    }
}
