//! Deserialize and serialize built-in sidebar and toolbar placement settings,
//! dropping any unknown or retired entries on load.
use crate::settings::{Settings, SidebarPage, Toolbar, ToolbarItem};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(untagged)]
enum Item<T> {
    Builtin(T),
    Unknown(IgnoredAny),
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Placement {
    sidebar_order: Option<Vec<Item<SidebarPage>>>,
    toolbar_left: Option<Vec<Item<ToolbarItem>>>,
    toolbar_right: Option<Vec<Item<ToolbarItem>>>,
    toolbar_hidden: Option<Vec<Item<ToolbarItem>>>,
}

fn builtin_only<T: Copy>(items: Option<&[Item<T>]>, fallback: Vec<T>) -> Vec<T> {
    let Some(items) = items else { return fallback };
    items
        .iter()
        .filter_map(|item| match item {
            Item::Builtin(id) => Some(*id),
            Item::Unknown(_) => None,
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct Positions;

impl Placement {
    pub(super) fn install(&self, settings: &mut Settings, _hidden: &[String]) {
        let pages = builtin_only(self.sidebar_order.as_deref(), SidebarPage::ALL.to_vec());
        settings.sidebar_order = pages.try_into().unwrap_or(SidebarPage::ALL);
        let defaults = Toolbar::default();
        settings.toolbar = Toolbar {
            left: builtin_only(self.toolbar_left.as_deref(), defaults.left),
            right: builtin_only(self.toolbar_right.as_deref(), defaults.right),
            hidden: builtin_only(self.toolbar_hidden.as_deref(), defaults.hidden),
        };
        settings.plugin_positions = Positions;
    }
}

impl Positions {
    pub(super) fn capture(
        &self,
        s: &Settings,
        hidden: &[&str],
        map: &mut serde_json::Map<String, Value>,
    ) {
        map.insert("sidebarOrder".into(), json!(&s.sidebar_order));
        map.insert("sidebarHidden".into(), json!(hidden));
        map.insert("toolbarLeft".into(), json!(&s.toolbar.left));
        map.insert("toolbarRight".into(), json!(&s.toolbar.right));
        map.insert("toolbarHidden".into(), json!(&s.toolbar.hidden));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_live::{Snapshot, capture, delta};

    #[test]
    fn builtin_placement_round_trips_and_drops_unknown_entries() {
        let mut file = capture(&Settings::default());
        let expected_sidebar = file["appearance"]["sidebarOrder"].clone();
        let expected_left = file["appearance"]["toolbarLeft"].clone();
        let expected_right = file["appearance"]["toolbarRight"].clone();
        let expected_hidden = file["appearance"]["toolbarHidden"].clone();

        let a = &mut file["appearance"];
        let legacy_page = "legacy/page";
        let legacy_button = "legacy/action";
        a["sidebarOrder"]
            .as_array_mut()
            .unwrap()
            .insert(2, json!(legacy_page));
        a["sidebarHidden"] = json!([legacy_page]);
        a["toolbarRight"]
            .as_array_mut()
            .unwrap()
            .insert(1, json!(legacy_button));
        a["toolbarHidden"]
            .as_array_mut()
            .unwrap()
            .insert(0, json!(legacy_button));

        let snapshot: Snapshot = serde_json::from_value(file).unwrap();
        let mut s = Settings::default();
        snapshot.install(&mut s);
        let original = capture(&s);
        assert_eq!(original["appearance"]["sidebarOrder"], expected_sidebar);
        assert_eq!(original["appearance"]["sidebarHidden"], json!([]));
        assert_eq!(original["appearance"]["toolbarLeft"], expected_left);
        assert_eq!(original["appearance"]["toolbarRight"], expected_right);
        assert_eq!(original["appearance"]["toolbarHidden"], expected_hidden);

        s.sidebar_order.swap(0, 3);
        s.sidebar_pages[4] = false;
        s.toolbar.right.swap(1, 2);
        let changes = delta(&original, &capture(&s)).unwrap();
        let patch = &changes["appearance"];
        assert_eq!(
            patch["sidebarOrder"].as_array().unwrap().len(),
            SidebarPage::ALL.len()
        );
        assert_eq!(patch["sidebarHidden"], json!(["usage"]));
        assert_eq!(patch["toolbarLeft"], expected_left);
        assert!(patch.get("toolbarHidden").is_none());
    }
}
