use crate::ui::Theme;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SidebarPage {
    Overview,
    Artifacts,
    Routines,
    Marketplace,
    Usage,
    RemoteDesktop,
}

impl SidebarPage {
    pub(crate) const ALL: [Self; 6] = [
        Self::Overview,
        Self::Artifacts,
        Self::Routines,
        Self::Marketplace,
        Self::Usage,
        Self::RemoteDesktop,
    ];

    pub(crate) fn index(self) -> usize {
        self as usize
    }

    pub(super) fn row(self) -> &'static str {
        match self {
            Self::Overview => "appearance-sidebar-overview",
            Self::Artifacts => "appearance-sidebar-artifacts",
            Self::Routines => "appearance-sidebar-routines",
            Self::Marketplace => "appearance-sidebar-marketplace",
            Self::Usage => "appearance-sidebar-usage",
            Self::RemoteDesktop => "appearance-sidebar-remoteDesktop",
        }
    }

    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Overview => t.setting("appearance.sidebarPages.overview"),
            Self::Artifacts => t.setting("appearance.sidebarPages.artifacts"),
            Self::Routines => t.setting("appearance.sidebarPages.routines"),
            Self::Marketplace => t.setting("appearance.sidebarPages.marketplace"),
            Self::Usage => t.setting("appearance.sidebarPages.usage"),
            Self::RemoteDesktop => t.setting("appearance.sidebarPages.remoteDesktop"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum ToolbarItem {
    Pin,
    Search,
    Activity,
    NewSession,
    Overview,
    AllHistory,
    Terminal,
    Settings,
    History,
}

impl ToolbarItem {
    pub(super) fn row(self) -> &'static str {
        match self {
            Self::Pin => "appearance-toolbar-pin",
            Self::Search => "appearance-toolbar-search",
            Self::Activity => "appearance-toolbar-activity",
            Self::NewSession => "appearance-toolbar-new-session",
            Self::Overview => "appearance-toolbar-overview",
            Self::AllHistory => "appearance-toolbar-all-history",
            Self::Terminal => "appearance-toolbar-terminal",
            Self::Settings => "appearance-toolbar-settings",
            Self::History => "appearance-toolbar-history",
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Pin => t.setting("appearance.toolbar.items.pin"),
            Self::Search => t.setting("appearance.toolbar.items.search"),
            Self::Activity => t.setting("appearance.toolbar.items.activity"),
            Self::NewSession => t.setting("appearance.toolbar.items.new-session"),
            Self::Overview => t.setting("appearance.toolbar.items.overview"),
            Self::AllHistory => t.setting("appearance.toolbar.items.all-history"),
            Self::Terminal => t.setting("appearance.toolbar.items.terminal"),
            Self::Settings => t.setting("appearance.toolbar.items.settings"),
            Self::History => t.setting("appearance.toolbar.items.history"),
        }
    }

    pub(crate) fn glyph(self) -> &'static str {
        match self {
            Self::Pin => "PinIcon",
            Self::Search => "Search01Icon",
            Self::Activity => "Activity01Icon",
            Self::NewSession => "PencilEdit02Icon",
            Self::Overview => "KanbanIcon",
            Self::AllHistory => "Clock01Icon",
            Self::Terminal => "ComputerTerminal01Icon",
            Self::Settings => "Settings01Icon",
            Self::History => "ArrowLeft01Icon",
        }
    }

    pub(crate) fn shortcut(self, settings: &crate::settings::Settings) -> Option<String> {
        Some(match self {
            Self::Pin => settings.shortcuts.label("toggleAlwaysOnTop"),
            Self::Search => settings.shortcuts.label("searchSessions"),
            Self::NewSession => settings.shortcuts.label("newSession"),
            Self::Terminal => settings.shortcuts.label("toggleTerminal"),
            Self::Settings => settings.shortcuts.label("settings"),
            Self::AllHistory => if cfg!(target_os = "macos") {
                "⌘Y"
            } else {
                "Ctrl+H"
            }
            .into(),
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(default)]
pub(crate) struct Toolbar {
    #[serde(rename = "toolbarLeft")]
    pub(crate) left: Vec<ToolbarItem>,
    #[serde(rename = "toolbarRight")]
    pub(crate) right: Vec<ToolbarItem>,
    #[serde(rename = "toolbarHidden")]
    pub(crate) hidden: Vec<ToolbarItem>,
}

impl Default for Toolbar {
    fn default() -> Self {
        use ToolbarItem::*;
        Self {
            left: vec![Pin],
            right: vec![
                Search, Activity, NewSession, Overview, AllHistory, Terminal, Settings,
            ],
            hidden: vec![NewSession, Overview, AllHistory, Terminal, Settings],
        }
    }
}

pub(crate) struct FoldedToolbar {
    pub(crate) left: Vec<ToolbarItem>,
    pub(crate) right: Vec<ToolbarItem>,
    pub(crate) more: Vec<ToolbarItem>,
}

impl Toolbar {
    pub(crate) fn visible(&self, item: ToolbarItem) -> bool {
        !self.hidden.contains(&item)
    }

    pub(super) fn toggle(&mut self, item: ToolbarItem) {
        if self.visible(item) {
            self.hidden.push(item);
        } else {
            self.hidden.retain(|id| *id != item);
        }
    }

    // Windows and Linux keep Pin next to the system window controls.
    fn customizable(item: ToolbarItem, mac: bool) -> bool {
        item != ToolbarItem::History && (mac || item != ToolbarItem::Pin)
    }

    pub(super) fn entries(&self, mac: bool) -> Vec<Option<ToolbarItem>> {
        let visible = |list: &[ToolbarItem]| {
            list.iter()
                .copied()
                .filter(|&item| Self::customizable(item, mac))
                .map(Some)
                .collect::<Vec<_>>()
        };
        let mut entries = visible(&self.left);
        entries.push(None);
        entries.extend(visible(&self.right));
        entries
    }

    pub(super) fn is_default(&self, mac: bool) -> bool {
        let default = Self::default();
        self.entries(mac) == default.entries(mac)
            && self
                .entries(mac)
                .into_iter()
                .flatten()
                .chain([ToolbarItem::History])
                .all(|id| self.visible(id) == default.visible(id))
    }

    pub(super) fn reorder(&mut self, from: usize, to: usize, mac: bool) {
        let mut entries = self.entries(mac);
        if to >= entries.len() || from == to || entries.get(from).is_none_or(Option::is_none) {
            return;
        }
        let item = entries.remove(from);
        entries.insert(to, item);
        let split = entries
            .iter()
            .position(Option::is_none)
            .expect("fixed toolbar separator");
        let mut left = entries[..split]
            .iter()
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        let mut right = entries[split + 1..]
            .iter()
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        if !mac {
            let pin = ToolbarItem::Pin;
            if let Some(index) = self.left.iter().position(|&i| i == pin) {
                left.insert(index.min(left.len()), pin);
            } else {
                let index = self
                    .right
                    .iter()
                    .position(|&i| i == pin)
                    .unwrap_or(right.len());
                right.insert(index.min(right.len()), pin);
            }
        }
        self.left = left;
        self.right = right;
    }

    // Use the same measurements for the live toolbar and its Settings preview.
    // Fold left to right, retaining room for the More button and a drag target.
    pub(crate) fn fold(&self, width: f32, mac: bool, previous: Option<usize>) -> FoldedToolbar {
        let visible = |list: &[ToolbarItem]| {
            list.iter()
                .copied()
                .filter(|&id| Self::customizable(id, mac) && self.visible(id))
                .collect::<Vec<_>>()
        };
        let mut left = visible(&self.left);
        let mut right = visible(&self.right);
        let fixed = 30.
            + if self.visible(ToolbarItem::History) {
                48.
            } else {
                0.
            };
        let room = width - if mac { 100. } else { 16. } - fixed - 6.;
        let count = left.len() + right.len();
        let slack = |n: usize| {
            let l = left.len().saturating_sub(n);
            let r = right.len().saturating_sub(n.saturating_sub(left.len())) + usize::from(n > 0);
            room - 26. * l as f32 - 28. * r as f32 - 2. * r.saturating_sub(1) as f32
        };
        let mut cut = 0;
        if width.is_finite() && width > 0. {
            cut = (0..=count).find(|&n| slack(n) >= 0.).unwrap_or(count);
            if let Some(prev) = previous.map(|value| value.min(count))
                && prev > cut
            {
                cut = (cut..prev).find(|&n| slack(n) >= 4.).unwrap_or(prev);
            }
        }
        let l = cut.min(left.len());
        let more = left.drain(..l).chain(right.drain(..cut - l)).collect();
        FoldedToolbar { left, right, more }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        settings::{AppIcon, Settings as Preferences, TrayStyle},
        settings_live::{Snapshot, capture, delta},
    };
    use ToolbarItem::*;
    use serde_json::json;

    #[test]
    fn saved_appearance_round_trips_without_clobbering_custom_fonts() {
        let mut initial = Preferences {
            app_icon_style: AppIcon::OrigamiNight,
            tray_icon_style: Some(TrayStyle::Color),
            tray_icon_color: "#3C85E9".into(),
            always_on_top: true,
            sidebar_pins_global: true,
            sidebar_auto_follow: false,
            ..Preferences::default()
        };
        initial.sidebar_order.swap(0, 5);
        initial.sidebar_pages[2] = false;
        initial.fonts.insert("prose".into(), "A User Face".into());
        initial.fonts.insert("proseCjk".into(), "思源宋体".into());
        initial.toolbar.reorder(1, 0, false);
        initial.toolbar.toggle(History);
        let value = capture(&initial);
        let saved: Snapshot = serde_json::from_value(value.clone()).unwrap();
        let mut restored = Preferences::default();
        saved.install(&mut restored);
        let before = capture(&restored);
        assert_eq!(before["appearance"], value["appearance"]);
        assert_eq!(before["appearance"]["appIcon"], "origami-night");
        assert_eq!(before["appearance"]["sidebarOrder"][0], "remoteDesktop");
        assert!(!restored.sidebar_auto_follow);
        restored.fonts.remove("prose");
        assert_eq!(
            delta(&before, &capture(&restored)),
            Some(json!({"appearance":{"fonts":{"proseCjk":"思源宋体"}}}))
        );
    }

    #[test]
    fn reordering_one_side_sends_both_lists_in_the_same_patch() {
        let mut settings = Preferences::default();
        let before = capture(&settings);
        settings.toolbar.reorder(1, 2, false);
        assert_eq!(
            delta(&before, &capture(&settings)),
            Some(json!({"appearance":{
                "toolbarLeft":["pin"], "toolbarRight":["activity","search","new-session","overview","all-history","terminal","settings"]
            }}))
        );
    }

    #[test]
    fn toolbar_reorders_across_sides_without_losing_the_windows_pin() {
        let mut layout = Toolbar::default();
        assert_eq!(layout.entries(false)[0], None);
        layout.reorder(1, 0, false);
        assert_eq!(layout.left, [Pin, Search]);
        assert_eq!(layout.right[0], Activity);
        let before = layout.clone();
        layout.reorder(1, 4, false);
        assert_eq!(layout, before, "separator is not draggable");
        layout.reorder(0, 1, false);
        assert_eq!(layout, Toolbar::default());
        layout.reorder(0, 2, true);
        assert!(layout.left.is_empty());
        assert_eq!(layout.right[..2], [Search, Pin]);
    }

    #[test]
    fn toolbar_fold_reserves_drag_space_and_honors_history_and_hysteresis() {
        let mut layout = Toolbar::default();
        assert!(layout.fold(220., false, None).more.is_empty());
        layout.hidden.clear();
        let folded = layout.fold(220., false, None);
        assert_eq!(folded.more, [Search, Activity, NewSession, Overview]);
        assert_eq!(folded.right, [AllHistory, Terminal, Settings]);
        assert!(layout.fold(400., false, None).more.is_empty());
        assert_eq!(layout.fold(248., false, Some(4)).more.len(), 4);
        assert_eq!(layout.fold(252., false, Some(4)).more.len(), 3);
        layout.toggle(History);
        assert_eq!(layout.fold(220., false, None).more.len(), 3);
        layout.toggle(Activity);
        assert!(!layout.fold(220., false, None).more.contains(&Activity));
        assert!(!layout.is_default(false));
        layout = Toolbar::default();
        layout.toggle(Overview);
        layout.toggle(Overview);
        assert!(
            layout.is_default(false),
            "hidden membership, not insertion order"
        );
    }
}
