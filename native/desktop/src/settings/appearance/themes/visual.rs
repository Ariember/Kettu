//! These are the exact service responses from an isolated profile using
//! two bundled themes. No user profile, network or installer is touched.
use super::*;
use std::sync::OnceLock;

fn fixtures() -> &'static Value {
    static RESPONSES: OnceLock<Value> = OnceLock::new();
    RESPONSES.get_or_init(|| {
        serde_json::from_slice(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/visual-themes.json"
        )))
        .expect("built-in visual theme fixtures")
    })
}

pub(crate) fn response(data: &Value) -> Value {
    match data["action"].as_str() {
        Some("themeState") => {
            assert_eq!(*data, json!({"action":"themeState","icons":ICON_NAMES}));
            json!({"manifest":fixtures()["builtin"]["manifest"]})
        }
        Some("themeAssets") => {
            let generation = data["generation"].as_u64().unwrap();
            let offset = data["offset"].as_u64().unwrap();
            assert_eq!(
                *data,
                json!({"action":"themeAssets","generation":generation,"offset":offset})
            );
            fixtures()
                .as_object()
                .unwrap()
                .values()
                .flat_map(|fixture| fixture["pages"].as_array().unwrap())
                .find(|p| p["generation"] == generation && p["offset"] == offset)
                .expect("unknown theme page")
                .clone()
        }
        _ => panic!("unexpected theme request"),
    }
}

pub(super) fn preview(id: &str) -> Package {
    load(&fixtures()["restored"]["previews"][id])
}

fn load(snapshot: &Value) -> Package {
    let mut package = Package::start(snapshot["manifest"].clone()).expect("service theme manifest");
    for page in snapshot["pages"].as_array().expect("theme pages") {
        package
            .append(serde_json::from_value(page.clone()).expect("theme page"))
            .expect("theme page order");
    }
    assert_eq!(package.bytes.len(), package.manifest.asset_count);
    package.decode_fonts();
    package.decode_artwork(&[]);
    assert!(
        !package
            .manifest
            .unsupported
            .iter()
            .any(|v| v == "image" || v == "font")
    );
    package
}

fn localize_options(name: &str, package: &mut Package) {
    let options = &fixtures()[name]["zhOptions"];
    if !options.is_object() {
        return;
    }
    for entry in &mut package.manifest.installed {
        entry.options =
            serde_json::from_value(options[&entry.id].clone()).expect("localized theme options");
    }
}

impl Workbench {
    pub(crate) fn show_fixture_themes(&self) -> bool {
        self.demo && self.live.is_none() && self.installed_theme_count() > 0
    }

    pub(crate) fn track_fixture_themes(&mut self, scroll: &gpui::ScrollHandle) {
        if self.show_fixture_themes() {
            self.settings.appearance.themes.visual_scroll = Some(scroll.clone());
        }
    }
}

pub(crate) struct Sample(Package);

pub(crate) struct Demo {
    state: NativeThemes,
    id: String,
    mix: Value,
    dark: bool,
    page: Page,
    overlay: Option<crate::actions::Overlay>,
    history: Option<crate::actions::History>,
    market: (MarketSubView, MarketSpace, InstalledFilter),
}

impl Demo {
    pub(crate) fn save(app: &mut Workbench) -> Self {
        assert!(app.demo && app.live.is_none());
        Self {
            state: std::mem::take(&mut app.settings.appearance.themes),
            id: app.settings.color_theme.clone(),
            mix: app.settings.theme_mix.clone(),
            dark: app.theme.dark,
            page: app.page,
            overlay: app.overlay,
            history: None,
            market: (
                app.catalog.market_view.clone(),
                app.catalog.market_space,
                app.catalog.installed_filter,
            ),
        }
    }

    pub(crate) fn save_navigation(&mut self, app: &mut Workbench) {
        self.history = Some(std::mem::take(&mut app.history));
    }

    pub(crate) fn recovering(app: &Workbench) -> bool {
        app.settings.appearance.themes.recovery.reason == Some(recovery::Reason::Shortcut)
            && app.settings.theme_name() == "Kettu"
            && !custom()
            && ui_icon("Settings01Icon").is_none()
            && app
                .settings
                .theme_background("window", app.theme, 0.)
                .is_none()
            && app.settings.theme_sound(Scenario::Approval).is_none()
    }

    pub(crate) fn glass_restored(app: &Workbench) -> bool {
        app.settings.appearance.themes.recovery.reason.is_none()
            && app.settings.theme_name() == "Frosted Glass"
            && custom()
            && ui_icon("Settings01Icon").is_some()
            && app
                .settings
                .theme_background("window", app.theme, 0.)
                .is_some()
            && app.settings.theme_sound(Scenario::Approval).is_some()
    }

    pub(crate) fn has_menu(app: &Workbench) -> bool {
        app.settings.appearance.themes.manager.menu_open()
    }

    pub(crate) fn showing_scene(app: &Workbench, name: &str, dark: bool) -> bool {
        app.settings
            .appearance
            .themes
            .manager
            .showing_scene(name, dark)
            && app.settings.theme_name() == "Kettu"
            && !custom()
    }

    pub(crate) fn package_focus(app: &Workbench, window: &Window, cx: &gpui::App) -> bool {
        app.settings
            .appearance
            .themes
            .dialog
            .as_ref()
            .is_some_and(|d| d.contains_focus(window, cx))
    }

    pub(crate) fn selected_zip(app: &Workbench) -> bool {
        app.settings
            .appearance
            .themes
            .dialog
            .as_ref()
            .is_some_and(|d| d.selected_zip())
    }

    pub(crate) fn closed_package(app: &Workbench) -> bool {
        app.settings.appearance.themes.dialog.is_none()
    }

    pub(crate) fn reveal(app: &Workbench, y: gpui::Pixels) {
        let scroll = app
            .settings
            .appearance
            .themes
            .visual_scroll
            .as_ref()
            .expect("theme directory");
        let mut offset = scroll.offset();
        offset.y = (offset.y + scroll.bounds().center().y - y)
            .max(-scroll.max_offset().y)
            .min(px(0.));
        scroll.set_offset(offset);
    }

    pub(crate) fn prepare(name: &str) -> Sample {
        Sample(load(&fixtures()[name]))
    }

    pub(crate) fn apply(
        name: &str,
        Sample(mut package): Sample,
        app: &mut Workbench,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        if app.theme.zh {
            localize_options(name, &mut package);
        }
        app.settings.color_theme = package.manifest.chosen.clone();
        app.settings.theme_mix = fixtures()[name]["manifest"]["mix"].clone();
        app.advance_theme(package, PreviewTarget::Active, window, cx);
        let settings = &app.settings;
        match name {
            "glass" => {
                assert_eq!(settings.theme_name(), "Frosted Glass");
                assert!(ui_icon("Settings01Icon").is_some());
                assert!(file_icon("read.ts", false, false).is_some());
                assert!(settings.theme_sound(Scenario::Approval).is_some());
                assert!(settings.theme_background("window", app.theme, 0.).is_some());
            }
            "retro" => {
                assert!(app.theme.dark);
                assert_eq!(settings.theme_name(), "Retro Terminal");
                assert_eq!(
                    settings.themed_font_family("heading"),
                    Some("JetBrains Mono")
                );
                assert_eq!(
                    paint::syntax(true, "keyword").unwrap().color,
                    Some(0x52ff80ff)
                );
            }
            "restored" => {
                assert!(!custom());
                assert_eq!(settings.theme_name(), "Kettu");
                assert!(ui_icon("Settings01Icon").is_none());
                assert!(file_icon("read.ts", false, false).is_none());
                assert!(settings.theme_sound(Scenario::Approval).is_none());
                assert!(settings.theme_background("window", app.theme, 0.).is_none());
                assert!(paint::syntax(true, "keyword").is_none());
            }
            _ => panic!("unknown fixture"),
        }
    }

    pub(crate) fn restore(
        self,
        app: &mut Workbench,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        app.page = self.page;
        app.overlay = self.overlay;
        if let Some(history) = self.history {
            app.history = history;
        }
        (
            app.catalog.market_view,
            app.catalog.market_space,
            app.catalog.installed_filter,
        ) = self.market;
        app.focus.focus(window, cx);
        app.settings.color_theme = self.id;
        app.settings.theme_mix = self.mix;
        paint::install(&self.state.active);
        app.settings.appearance.themes = self.state;
        app.apply_color_mode(window, cx);
        assert_eq!(app.theme.dark, self.dark);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn projected_theme_resources_decode_and_switch_together() {
        let glass = load(&fixtures()["glass"]);
        assert_eq!(glass.manifest.light.values["radius-card"], 20.);
        assert_eq!(glass.manifest.light.values["message-user-radius"], 14.);
        assert_eq!(glass.sound(Scenario::TurnEnded).unwrap().len(), 7084);
        assert!(glass.art.apps.iter().all(Option::is_some));
        assert!(glass.art.trays.iter().all(Option::is_some));
        assert!(!glass.art.icons.is_empty());
        let retro = load(&fixtures()["retro"]);
        assert_eq!(retro.manifest.dark.values["radius-modal"], 4.);
        assert_eq!(retro.manifest.dark.values["switch-thumb-radius"], 0.5);
        assert_eq!(retro.art.layers[1]["window"].spec.fit, "tile");
        let mut builtin = load(&fixtures()["restored"]);
        let stage = preview(&glass.manifest.chosen);
        assert_eq!(stage.manifest.generation, builtin.manifest.generation);
        assert_eq!(stage.manifest.name, "Frosted Glass");
        assert!(stage.art.layers[0].contains_key("window"));
        assert!(stage.art.layers[1].contains_key("window"));
        assert!(stage.art.apps.iter().all(Option::is_none));
        assert!(stage.sound(Scenario::TurnEnded).is_none());
        assert_ne!(
            stage.variant(true).colors["bg-app"],
            stage.variant(false).colors["bg-app"]
        );
        let label = |package: &Package| {
            package
                .manifest
                .installed
                .iter()
                .find(|entry| entry.name == "Frosted Glass")
                .unwrap()
                .options[0]
                .label
                .clone()
        };
        assert_eq!(label(&builtin), "Aurora backdrop");
        localize_options("restored", &mut builtin);
        assert_eq!(label(&builtin), "显示主题背景图");
        assert_eq!(builtin.art.bytes, 0);
        assert!(builtin.manifest.light.values.is_empty());
        assert!(builtin.manifest.dark.values.is_empty());
        assert!(builtin.manifest.dark.syntax.is_empty());
    }
}
