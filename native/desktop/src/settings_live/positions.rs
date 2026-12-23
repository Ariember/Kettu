//! Retain plugin keys in ordered settings, even when their plugin is disabled.
use super::PAGES;
use crate::settings::{Settings, SidebarPage, Toolbar, ToolbarItem};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(untagged)]
enum Item<T> {
    Builtin(T),
    Extension(String),
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Placement {
    sidebar_order: Option<Vec<Item<SidebarPage>>>,
    toolbar_left: Option<Vec<Item<ToolbarItem>>>,
    toolbar_right: Option<Vec<Item<ToolbarItem>>>,
    toolbar_hidden: Option<Vec<Item<ToolbarItem>>>,
}

#[derive(Default)]
struct Extra(Vec<(usize, String)>);

impl Extra {
    fn separate<T: Copy>(&mut self, items: Option<&[Item<T>]>, fallback: Vec<T>) -> Vec<T> {
        let Some(items) = items else { return fallback };
        items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| match item {
                Item::Builtin(id) => Some(*id),
                Item::Extension(key) => {
                    self.0.push((index, key.clone()));
                    None
                }
            })
            .collect()
    }

    fn merge<T: Serialize>(&self, items: &[T]) -> Value {
        let mut result: Vec<Value> = items.iter().map(|item| json!(item)).collect();
        for (index, key) in &self.0 {
            result.insert((*index).min(result.len()), Value::String(key.clone()));
        }
        Value::Array(result)
    }
}

#[derive(Default)]
pub(crate) struct Positions {
    sidebar: Extra,
    hidden_pages: Extra,
    left: Extra,
    right: Extra,
    hidden: Extra,
}

impl Placement {
    pub(super) fn install(&self, settings: &mut Settings, hidden: &[String]) {
        let mut extra = Positions::default();
        extra.hidden_pages.0 = hidden
            .iter()
            .enumerate()
            .filter(|(_, name)| !PAGES.contains(&name.as_str()))
            .map(|(i, name)| (i, name.clone()))
            .collect();
        let pages = extra
            .sidebar
            .separate(self.sidebar_order.as_deref(), SidebarPage::ALL.to_vec());
        settings.sidebar_order = pages.try_into().unwrap_or(SidebarPage::ALL);
        let defaults = Toolbar::default();
        settings.toolbar = Toolbar {
            left: extra
                .left
                .separate(self.toolbar_left.as_deref(), defaults.left),
            right: extra
                .right
                .separate(self.toolbar_right.as_deref(), defaults.right),
            hidden: extra
                .hidden
                .separate(self.toolbar_hidden.as_deref(), defaults.hidden),
        };
        settings.plugin_positions = extra;
    }
}

impl Positions {
    pub(super) fn capture(
        &self,
        s: &Settings,
        hidden: &[&str],
        map: &mut serde_json::Map<String, Value>,
    ) {
        map.insert("sidebarOrder".into(), self.sidebar.merge(&s.sidebar_order));
        map.insert("sidebarHidden".into(), self.hidden_pages.merge(hidden));
        map.insert("toolbarLeft".into(), self.left.merge(&s.toolbar.left));
        map.insert("toolbarRight".into(), self.right.merge(&s.toolbar.right));
        map.insert("toolbarHidden".into(), self.hidden.merge(&s.toolbar.hidden));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_live::{Snapshot, capture, delta};

    #[test]
    fn plugin_positions_survive_builtin_reorders_and_visibility_changes() {
        let mut file = capture(&Settings::default());
        let a = &mut file["appearance"];
        let key = "p0123456789ab/page";
        let button = "p0123456789ab/action";
        a["sidebarOrder"]
            .as_array_mut()
            .unwrap()
            .insert(2, json!(key));
        a["sidebarHidden"] = json!([key]);
        a["toolbarRight"]
            .as_array_mut()
            .unwrap()
            .insert(1, json!(button));
        a["toolbarHidden"]
            .as_array_mut()
            .unwrap()
            .insert(0, json!(button));
        a["trayWidgets"] = json!([{"kind":"p0123456789ab/widget","size":"small"}]);
        a["projectSort"] = json!("activity");
        let snapshot: Snapshot = serde_json::from_value(file.clone()).unwrap();
        let mut s = Settings::default();
        snapshot.install(&mut s);
        let original = capture(&s);
        assert_eq!(original["appearance"], file["appearance"]);
        s.sidebar_order.swap(0, 3);
        s.sidebar_pages[4] = false;
        s.toolbar.right.swap(1, 2);
        let changes = delta(&original, &capture(&s)).unwrap();
        let patch = &changes["appearance"];
        assert_eq!(patch["sidebarOrder"][2], key);
        assert_eq!(patch["sidebarHidden"], json!([key, "usage"]));
        assert_eq!(patch["toolbarRight"][1], button);
        assert_eq!(patch["toolbarLeft"], file["appearance"]["toolbarLeft"]);
        assert!(patch.get("toolbarHidden").is_none());
    }
}
