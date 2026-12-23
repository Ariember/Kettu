//! The same theme manager serves Appearance → Theme and Installed → Themes.
//! Only a user-selected local path or a known marketplace listing is sent to
//! the local ThemeStore. Replacements and removals always require confirmation.
mod css;
mod editor;
mod menu;
mod options;
mod preview;
mod stage;
use super::*;
pub(super) use editor::Editor;
use gpui::{Entity, PathPromptOptions, SharedString, Subscription, rgba};
use gpui_component::input::{Input, InputEvent, InputState};
use preview::{metadata, swatch};
use wire::{Entry, ThemeInspection};

struct GithubInput {
    input: Entity<InputState>,
    _watch: Subscription,
}

#[derive(Clone)]
enum InspectionTarget {
    Github(String),
    Local(String),
}

#[derive(Default)]
pub(super) struct ListingPreview {
    pub listing_id: Option<String>,
    pub package: Option<Package>,
    pub error: Option<String>,
    pub dark: Option<bool>,
    screen: Option<stage::Screen>,
}

/// Read-only snapshot of a Marketplace theme listing's local installation status,
/// exposed for Marketplace community detail and cards.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ThemeListingStatus {
    pub installed_id: Option<String>,
    pub in_use: bool,
    pub update_available: bool,
    pub offered_version: Option<String>,
    pub cloud_off: bool,
    pub busy: bool,
}

#[derive(Default)]
pub(super) struct Manager {
    configure: Option<String>,
    menu: Option<String>,
    picking: Option<Arc<()>>,
    edit_dark: Option<bool>,
    preview: Option<Package>,
    pub(super) listing_preview: ListingPreview,
    github_input: Option<GithubInput>,
    inspection: Option<ThemeInspection>,
    inspection_target: Option<InspectionTarget>,
    inspection_error: Option<String>,
    screen: stage::Screen,
    css: Option<css::Draft>,
    region: Option<&'static str>,
    custom_inline: bool,
    confirm: Option<Confirm>,
}

#[derive(Clone)]
enum Confirm {
    Remove(String, String),
    Reset(String, String),
    Replace(Replace),
}

impl Manager {
    pub(super) fn open_picker(&mut self) -> Arc<()> {
        let key = Arc::new(());
        self.picking = Some(key.clone());
        self.menu = None;
        key
    }

    pub(super) fn close_picker(&mut self, key: &Arc<()>) -> bool {
        if self
            .picking
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, key))
        {
            self.picking = None;
            true
        } else {
            false
        }
    }

    pub(super) fn clear_menu(&mut self) {
        self.menu = None;
    }
    pub(super) fn dismiss_menu(&mut self) -> bool {
        self.menu.take().is_some()
    }

    #[cfg(feature = "visual-tests")]
    pub(super) fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    #[cfg(feature = "visual-tests")]
    pub(super) fn showing_scene(&self, name: &str, dark: bool) -> bool {
        let scene = match self.screen {
            stage::Screen::Image => "image",
            stage::Screen::Session => "session",
            stage::Screen::Files => "files",
            stage::Screen::Settings => "settings",
        };
        scene == name
            && self.edit_dark == Some(dark)
            && self.preview.as_ref().is_some_and(|p| {
                p.manifest.name == "Frosted Glass"
                    && p.art.layers[usize::from(dark)].contains_key("window")
            })
    }

    pub(super) fn replace(&mut self, item: Replace) {
        self.confirm = Some(Confirm::Replace(item))
    }
    pub(super) fn install_preview(&mut self, mut package: Package, cx: &gpui::App) {
        package.register_fonts(cx);
        package.bytes.clear();
        self.preview = Some(package);
    }
    pub(super) fn install_listing_preview(&mut self, mut package: Package, cx: &gpui::App) {
        package.register_fonts(cx);
        package.bytes.clear();
        self.listing_preview.error = None;
        self.listing_preview.package = Some(package);
    }
    pub(super) fn fail_listing_preview(&mut self, message: String) {
        self.listing_preview.package = None;
        self.listing_preview.error = Some(message);
    }
    pub(super) fn set_inspection(&mut self, inspection: ThemeInspection) {
        self.inspection_error = None;
        self.inspection = Some(inspection);
    }
    pub(super) fn fail_inspection(&mut self, message: String) {
        self.inspection = None;
        self.inspection_error = Some(message);
    }
    pub(super) fn clear_css(&mut self) {
        self.css = None;
    }

    pub(super) fn reconcile(&mut self, manifest: &wire::Manifest) {
        self.menu = None;
        self.confirm = None;
        self.picking = None;
        self.github_input = None;
        self.inspection = None;
        self.inspection_target = None;
        self.inspection_error = None;
        if self
            .listing_preview
            .package
            .as_ref()
            .is_some_and(|p| p.manifest.generation != manifest.generation)
        {
            self.listing_preview.package = None;
        }
        if self
            .configure
            .as_ref()
            .is_some_and(|id| !manifest.installed.iter().any(|item| &item.id == id))
        {
            self.configure = None;
            self.preview = None;
            self.clear_css();
        }
    }
}

impl NativeThemes {
    pub(super) fn accepts_preview(&self, package: &Package) -> bool {
        let next = &package.manifest;
        self.manager.configure.as_ref() == Some(&next.chosen)
            && next.generation == self.active.manifest.generation
            && next.safe_mode.is_none()
            && self.recovery.reason.is_none()
            && next.light.app.is_none()
            && next.light.tray.is_none()
            && next.dark.app.is_none()
            && next.dark.tray.is_none()
    }

    pub(super) fn accepts_listing_preview(&self, package: &Package) -> bool {
        let next = &package.manifest;
        self.manager.listing_preview.listing_id.as_ref() == Some(&next.chosen)
            && next.generation == self.active.manifest.generation
            && next.safe_mode.is_none()
            && self.recovery.reason.is_none()
            && next.light.app.is_none()
            && next.light.tray.is_none()
            && next.dark.app.is_none()
            && next.dark.tray.is_none()
    }

    pub(super) fn locked(&self) -> bool {
        self.pending.is_some()
            || self.dialog.is_some()
            || self.recovery.reason.is_some()
            || self.manager.picking.is_some()
            || self.manager.confirm.is_some()
    }
}

fn action(
    t: Theme,
    id: impl Into<gpui::ElementId>,
    label: &str,
    disabled: bool,
    cx: &mut Context<Workbench>,
    click: impl Fn(&mut Workbench, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(label.to_owned())
        .h(px(28.))
        .px(px(9.))
        .gap(px(5.))
        .justify_center()
        .rounded(px(paint::radius("button-radius-sm", 7.)))
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-ink"))
        .when(disabled, |el| el.opacity(0.5))
        .when(!disabled, |el| {
            el.cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    click(this, cx)
                }))
        })
        .child(label.to_owned())
}

fn action_with_window(
    t: Theme,
    id: impl Into<gpui::ElementId>,
    label: &str,
    disabled: bool,
    cx: &mut Context<Workbench>,
    click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(label.to_owned())
        .h(px(28.))
        .px(px(9.))
        .gap(px(5.))
        .justify_center()
        .rounded(px(paint::radius("button-radius-sm", 7.)))
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-ink"))
        .when(disabled, |el| el.opacity(0.5))
        .when(!disabled, |el| {
            el.cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    click(this, window, cx)
                }))
        })
        .child(label.to_owned())
}

fn secondary(t: Theme, button: Stateful<Div>) -> Stateful<Div> {
    button
        .border_1()
        .border_color(t.c("border-default"))
        .bg(t.c("bg-surface"))
}

fn note(t: Theme, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(t.c("shell-muted"))
        .child(text.into())
}

fn panel(t: Theme) -> Div {
    col()
        .w_full()
        .min_w_0()
        .rounded(px(paint::radius("radius-card", 12.)))
        .bg(t.c("shell-card"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .shadow(card_shadows(t, false))
}

fn heading(t: Theme, title: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .text_size(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-ink"))
        .child(title.into())
}

impl Workbench {
    fn choose_theme_package(&mut self, folder: bool, cx: &mut Context<Workbench>) {
        self.choose_theme_file(folder, json!({"action":"themeInstall"}), cx)
    }

    fn choose_local_theme_to_inspect(&mut self, folder: bool, cx: &mut Context<Workbench>) {
        if self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        let state = &mut self.settings.appearance.themes;
        if state.locked() {
            return;
        }
        let epoch = state.active.manifest.generation;
        let picker_key = state.manager.open_picker();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: None,
        });
        cx.notify();
        cx.spawn(async move |view, cx| {
            let selected = picker.await;
            let _ = view.update(cx, |this, cx| {
                let state = &mut this.settings.appearance.themes;
                if !state.manager.close_picker(&picker_key) {
                    return;
                }
                cx.notify();
                if state.active.manifest.generation != epoch
                    || this.is_remote_workspace()
                    || this.page != Page::Marketplace
                {
                    return;
                }
                let path = match selected {
                    Ok(Ok(None)) => return,
                    Ok(Ok(Some(paths))) if paths.len() == 1 => paths[0].to_str().map(str::to_owned),
                    _ => None,
                };
                let Some(path) = path else {
                    this.theme_error("unreadable", cx);
                    return;
                };
                this.inspect_local_theme(&path, cx);
            });
        })
        .detach();
    }
    fn choose_theme_file(&mut self, folder: bool, mut command: Value, cx: &mut Context<Workbench>) {
        if self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        let state = &mut self.settings.appearance.themes;
        if state.locked() {
            return;
        }
        let epoch = state.active.manifest.generation;
        let picker_key = state.manager.open_picker();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: None,
        });
        cx.notify();
        cx.spawn(async move |view, cx| {
            let selected = picker.await;
            let _ = view.update(cx, |this, cx| {
                let state = &mut this.settings.appearance.themes;
                if !state.manager.close_picker(&picker_key) {
                    return;
                }
                cx.notify();
                if state.active.manifest.generation != epoch
                    || this.is_remote_workspace()
                    || this.page != Page::Marketplace
                {
                    return;
                }
                let path = match selected {
                    Ok(Ok(None)) => return,
                    Ok(Ok(Some(paths))) if paths.len() == 1 => paths[0].to_str().map(str::to_owned),
                    _ => None,
                };
                let Some(path) = path else {
                    this.theme_error("unreadable", cx);
                    return;
                };
                command["path"] = json!(path);
                command["confirmed"] = json!(true);
                this.send_theme_action(command, cx);
            });
        })
        .detach();
    }

    fn set_theme_menu(&mut self, key: Option<String>, cx: &mut Context<Workbench>) {
        let state = &mut self.settings.appearance.themes;
        if state.locked() {
            return;
        }
        state.manager.menu = if state.manager.menu == key { None } else { key };
        cx.notify()
    }

    fn configure_theme(&mut self, id: Option<String>, cx: &mut Context<Workbench>) {
        if self.pending_theme_css(true, cx) {
            return;
        }
        let state = &mut self.settings.appearance.themes;
        if state.locked() {
            return;
        }
        state.manager.menu = None;
        state.manager.configure = id;
        state.manager.edit_dark = Some(self.theme.dark);
        state.manager.screen = stage::Screen::default();
        state.manager.custom_inline = false;
        state.manager.region = None;
        state.manager.preview = None;
        state.manager.clear_css();
        self.reload_theme_preview(cx);
        cx.notify()
    }

    pub(super) fn reload_theme_preview(&mut self, cx: &mut Context<Workbench>) {
        if self.page != Page::Marketplace || self.is_remote_workspace() {
            return;
        }
        let state = &mut self.settings.appearance.themes;
        let Some(id) = state.manager.configure.clone() else {
            return;
        };
        if state.locked() {
            return;
        }
        #[cfg(feature = "visual-tests")]
        if self.demo && self.live.is_none() {
            let package = visual::preview(&id);
            assert!(state.accepts_preview(&package));
            state.manager.install_preview(package, cx);
            return;
        }
        self.send_theme_action(json!({"action":"themePreview","id":id}), cx)
    }

    fn confirm_theme_change(&mut self, confirm: Confirm, cx: &mut Context<Workbench>) {
        let state = &mut self.settings.appearance.themes;
        if state.locked() {
            return;
        }
        state.manager.menu = None;
        state.manager.confirm = Some(confirm);
        cx.notify()
    }

    pub(crate) fn market_theme_matches(&self, query: &str) -> usize {
        self.settings
            .appearance
            .themes
            .active
            .manifest
            .installed
            .iter()
            .filter(|entry| {
                query.is_empty()
                    || [
                        Some(&entry.name),
                        entry.author.as_ref(),
                        entry.description.as_ref(),
                        entry.plugin.as_ref(),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|value| value.to_lowercase().contains(query))
            })
            .count()
    }

    pub(crate) fn installed_theme_count(&self) -> usize {
        self.settings
            .appearance
            .themes
            .active
            .manifest
            .installed
            .len()
    }

    pub(crate) fn active_theme_name(&self) -> String {
        let manifest = &self.settings.appearance.themes.active.manifest;
        if !manifest.name.trim().is_empty() {
            return manifest.name.clone();
        }
        if let Some(entry) = manifest
            .installed
            .iter()
            .find(|item| item.id == manifest.chosen)
            && !entry.name.trim().is_empty()
        {
            return entry.name.clone();
        }
        "Kettu".to_owned()
    }

    pub(crate) fn theme_listing_state(
        &self,
        listing_id: &str,
        offered_version: Option<&str>,
    ) -> ThemeListingStatus {
        let state = &self.settings.appearance.themes;
        let manifest = &state.active.manifest;
        let item = manifest
            .installed
            .iter()
            .find(|row| row.listing_id.as_deref() == Some(listing_id));
        let in_use = item.is_some_and(|entry| entry.id == manifest.chosen && !manifest.fallback);
        let inventory_offered = item
            .and_then(|entry| entry.listing_version.as_deref())
            .and_then(|current| self.theme_update_target(listing_id, current));
        let effective_offered = inventory_offered.as_deref().or(offered_version);
        let update_available = item.is_some_and(|entry| {
            effective_offered
                .is_some_and(|ver| !ver.is_empty() && entry.listing_version.as_deref() != Some(ver))
        });
        ThemeListingStatus {
            installed_id: item.map(|entry| entry.id.clone()),
            in_use,
            update_available,
            offered_version: effective_offered
                .filter(|ver| !ver.is_empty())
                .map(str::to_owned),
            cloud_off: !(self.settings.use_kettu_cloud || self.settings.marketplace_catalog),
            busy: state.locked() || manifest.generation == 0,
        }
    }

    pub(crate) fn has_theme_listing_preview(&self) -> bool {
        let lp = &self.settings.appearance.themes.manager.listing_preview;
        lp.listing_id.is_some() || lp.package.is_some() || lp.error.is_some()
    }

    pub(crate) fn ensure_theme_listing_preview(
        &mut self,
        listing_id: &str,
        cx: &mut Context<Workbench>,
    ) {
        if self.live.is_none() || self.is_remote_workspace() || listing_id.is_empty() {
            return;
        }
        let state = &self.settings.appearance.themes;
        if state.active.manifest.generation == 0 {
            self.sync_native_theme(cx);
            return;
        }
        if state.locked() {
            return;
        }
        let lp = &state.manager.listing_preview;
        let same = lp.listing_id.as_deref() == Some(listing_id);
        if same && (lp.package.is_some() || lp.error.is_some()) {
            return;
        }
        self.load_theme_listing_preview(listing_id, cx);
    }

    pub(crate) fn load_theme_listing_preview(
        &mut self,
        listing_id: &str,
        cx: &mut Context<Workbench>,
    ) {
        if self.live.is_none() || self.is_remote_workspace() || listing_id.is_empty() {
            return;
        }
        let state = &mut self.settings.appearance.themes;
        if state.locked() || state.active.manifest.generation == 0 {
            return;
        }
        let lp = &mut state.manager.listing_preview;
        let already_loaded = lp.listing_id.as_deref() == Some(listing_id)
            && lp.package.as_ref().is_some_and(|p| {
                p.manifest.chosen == listing_id
                    && p.manifest.generation == state.active.manifest.generation
            });
        if already_loaded {
            return;
        }
        if lp.listing_id.as_deref() != Some(listing_id) {
            lp.dark = Some(self.theme.dark);
            lp.screen = None;
        }
        lp.listing_id = Some(listing_id.to_owned());
        lp.package = None;
        lp.error = None;
        self.send_theme_action(
            json!({"action":"themeListingPreview","listingId":listing_id}),
            cx,
        );
    }

    pub(crate) fn clear_theme_listing_preview(&mut self) {
        self.settings.appearance.themes.manager.listing_preview = ListingPreview::default();
    }

    pub(crate) fn install_theme_listing(
        &mut self,
        listing_id: &str,
        update: bool,
        use_after: bool,
        cx: &mut Context<Workbench>,
    ) {
        if self.live.is_none() || self.is_remote_workspace() || listing_id.is_empty() {
            return;
        }
        if self.settings.appearance.themes.active.manifest.generation == 0 {
            self.refresh_native_themes(cx);
            return;
        }
        let use_flag = if update { false } else { use_after };
        self.send_theme_action(
            json!({
                "action": "themeInstall",
                "listingId": listing_id,
                "confirmed": true,
                "update": update,
                "use": use_flag
            }),
            cx,
        );
    }

    pub(crate) fn use_installed_theme_listing(
        &mut self,
        listing_id: &str,
        cx: &mut Context<Workbench>,
    ) -> bool {
        let Some(id) = self
            .settings
            .appearance
            .themes
            .active
            .manifest
            .installed
            .iter()
            .find(|row| row.listing_id.as_deref() == Some(listing_id))
            .map(|row| row.id.clone())
        else {
            return false;
        };
        self.send_theme_action(json!({"action":"themeChoose","id":id}), cx);
        true
    }

    pub(crate) fn render_theme_listing_preview(
        &self,
        listing_id: &str,
        title: &str,
        cx: &mut Context<Workbench>,
    ) -> Div {
        stage::render_listing_stage(self.theme, &self.settings, listing_id, title, cx)
    }

    /// Opens the inline GitHub theme URL installer and compatibility checker inside Installed -> Themes.
    pub(crate) fn open_github_theme_installer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        if self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        let placeholder = self
            .theme
            .tr(
                "https://github.com/owner/repo or owner/repo",
                "https://github.com/owner/repo 或 owner/repo",
            )
            .to_owned();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .validate(|value, _| value.encode_utf16().count() <= 2048)
        });
        let watch = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.settings.appearance.themes.manager.inspection_error = None;
                cx.notify();
            }
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        let manager = &mut self.settings.appearance.themes.manager;
        manager.menu = None;
        manager.inspection = None;
        manager.inspection_target = None;
        manager.inspection_error = None;
        manager.github_input = Some(GithubInput {
            input,
            _watch: watch,
        });
        cx.notify();
    }

    /// Runs a real pre-install compatibility check against a GitHub theme repository without writing to disk.
    pub(crate) fn inspect_github_theme(&mut self, url: &str, cx: &mut Context<Workbench>) {
        let trimmed = url.trim();
        if self.live.is_none() || self.is_remote_workspace() || trimmed.is_empty() {
            return;
        }
        let state = &mut self.settings.appearance.themes;
        if state.locked() || state.active.manifest.generation == 0 {
            return;
        }
        state.manager.inspection = None;
        state.manager.inspection_error = None;
        state.manager.inspection_target = Some(InspectionTarget::Github(trimmed.to_owned()));
        self.send_theme_action(json!({"action":"themeInspectGithub","url":trimmed}), cx);
    }

    /// Runs a real pre-install compatibility check against a local theme file, `.zip`, or folder.
    pub(crate) fn inspect_local_theme(&mut self, path: &str, cx: &mut Context<Workbench>) {
        let trimmed = path.trim();
        if self.live.is_none() || self.is_remote_workspace() || trimmed.is_empty() {
            return;
        }
        let state = &mut self.settings.appearance.themes;
        if state.locked() || state.active.manifest.generation == 0 {
            return;
        }
        state.manager.inspection = None;
        state.manager.inspection_error = None;
        state.manager.inspection_target = Some(InspectionTarget::Local(trimmed.to_owned()));
        self.send_theme_action(json!({"action":"themeInspectLocal","path":trimmed}), cx);
    }

    /// Installs a theme directly from a GitHub URL or `owner/repo` shorthand with full validation.
    pub(crate) fn install_github_theme(
        &mut self,
        url: &str,
        use_after: bool,
        cx: &mut Context<Workbench>,
    ) {
        let trimmed = url.trim();
        if self.live.is_none() || self.is_remote_workspace() || trimmed.is_empty() {
            return;
        }
        self.send_theme_action(
            json!({
                "action": "themeInstall",
                "githubUrl": trimmed,
                "confirmed": true,
                "use": use_after
            }),
            cx,
        );
    }

    /// Installs a local theme file, `.zip`, or folder path with full validation and optional immediate activation.
    pub(crate) fn install_local_theme(
        &mut self,
        path: &str,
        use_after: bool,
        cx: &mut Context<Workbench>,
    ) {
        let trimmed = path.trim();
        if self.live.is_none() || self.is_remote_workspace() || trimmed.is_empty() {
            return;
        }
        self.send_theme_action(
            json!({
                "action": "themeInstall",
                "path": trimmed,
                "confirmed": true,
                "use": use_after
            }),
            cx,
        );
    }

    /// Dismisses any staged GitHub/local theme compatibility inspection card.
    pub(crate) fn clear_theme_inspection(&mut self) {
        let manager = &mut self.settings.appearance.themes.manager;
        manager.inspection = None;
        manager.inspection_target = None;
        manager.inspection_error = None;
    }

    /// Renders the interactive GitHub/local theme compatibility inspection report and install actions.
    pub(crate) fn render_theme_inspection_card(&self, cx: &mut Context<Workbench>) -> Div {
        let t = self.theme;
        let state = &self.settings.appearance.themes;
        let manager = &state.manager;
        let checking = state.request == RequestKind::Inspect && state.pending.is_some();
        if checking {
            return panel(t).p(px(12.)).child(note(
                t,
                t.tr("Checking theme compatibility…", "正在检查主题兼容性…"),
            ));
        }
        if let Some(error) = &manager.inspection_error {
            return panel(t).p(px(12.)).gap(px(8.)).child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.))
                    .child(note(t, error.clone()).text_color(t.c("danger")))
                    .child(action(
                        t,
                        "theme-inspect-dismiss-err",
                        t.tr("Dismiss", "关闭"),
                        false,
                        cx,
                        |this, cx| {
                            this.clear_theme_inspection();
                            cx.notify();
                        },
                    )),
            );
        }
        let Some(inspection) = &manager.inspection else {
            return div().hidden();
        };
        if !inspection.compatible {
            let reason = theme_error_detail(
                t,
                inspection.issue.as_deref().unwrap_or("request_failed"),
                inspection.required_version.as_deref(),
                inspection.detail.as_deref(),
            );
            return paint::always_protected(|| {
                panel(t)
                    .p(px(14.))
                    .gap(px(8.))
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .child(icon("Alert02Icon", 15., t.c("danger")))
                                    .child(heading(
                                        t,
                                        t.tr("Theme is not compatible", "该主题不兼容"),
                                    )),
                            )
                            .child(action(
                                t,
                                "theme-inspect-dismiss-bad",
                                t.tr("Dismiss", "关闭"),
                                false,
                                cx,
                                |this, cx| {
                                    this.clear_theme_inspection();
                                    cx.notify();
                                },
                            )),
                    )
                    .child(note(t, reason).text_color(t.c("danger")))
            });
        }

        let name = inspection
            .name
            .as_deref()
            .or(inspection.label.as_deref())
            .or(inspection.repo.as_deref())
            .unwrap_or("Theme");
        let mut facts: Vec<String> = Vec::new();
        if let Some(repo) = inspection.repo.as_deref() {
            match inspection.subpath.as_deref().filter(|s| !s.is_empty()) {
                Some(sub) => facts.push(format!("GitHub · {repo}/{sub}")),
                None => facts.push(format!("GitHub · {repo}")),
            }
        } else if let Some(label) = inspection.label.as_deref() {
            facts.push(label.to_owned());
        }
        if let Some(ver) = inspection.version.as_deref().filter(|v| !v.is_empty()) {
            facts.push(format!("v{ver}"));
        }
        if let Some(fmt) = inspection.format {
            facts.push(format!("Format {fmt}"));
        }
        if inspection.modes.len() == 2 {
            facts.push(t.setting("marketplace:themes.modesBoth").to_owned());
        } else if let Some(only) = inspection.modes.first() {
            let label = if only == "dark" {
                t.setting("marketplace:themes.modeOnly.dark")
            } else {
                t.setting("marketplace:themes.modeOnly.light")
            };
            facts.push(label.to_owned());
        }

        let total_contrast = inspection.contrast_light + inspection.contrast_dark;
        let target = manager
            .inspection_target
            .clone()
            .or_else(|| inspection.url.clone().map(InspectionTarget::Github));
        let locked = state.locked();

        let mut card = panel(t)
            .p(px(14.))
            .gap(px(8.))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(icon("Tick02Icon", 15., t.c("success")))
                            .child(heading(t, name.to_owned())),
                    )
                    .child(action(
                        t,
                        "theme-inspect-close",
                        t.tr("Cancel", "取消"),
                        false,
                        cx,
                        |this, cx| {
                            this.clear_theme_inspection();
                            cx.notify();
                        },
                    )),
            )
            .when(!facts.is_empty(), |el| el.child(note(t, facts.join(" · "))));

        if let Some(conflict) = inspection.conflict_with.as_deref() {
            let msg = if t.zh {
                format!("将与已安装的主题“{conflict}”同名，安装时会先要求替换确认。")
            } else {
                format!(
                    "Shares a name with installed theme \"{conflict}\". You will be asked to confirm replacing it."
                )
            };
            card = card.child(note(t, msg).text_color(t.c("warning")));
        } else if inspection.same_source {
            card = card.child(note(
                t,
                t.tr(
                    "Matches the currently installed GitHub theme and will update it in place.",
                    "与已安装的 GitHub 主题来源一致，将原地更新。",
                ),
            ));
        }

        if total_contrast > 0 {
            card = card.child(
                note(
                    t,
                    t.setting("marketplace:themes.contrastWarningSummary")
                        .replace("{{count}}", &total_contrast.to_string()),
                )
                .text_color(t.c("warning")),
            );
        }
        if inspection.has_css {
            card = card.child(note(t, t.setting("marketplace:themes.cssNote.description")));
        }
        if inspection.has_components {
            let extra = if inspection.component_problems_count > 0 {
                if t.zh {
                    format!(
                        "此主题包含 HTML 组件模板（其中 {} 处校验警告）。GPUI 会应用配色、字体、背景、图标与提示音并保持原生控件。",
                        inspection.component_problems_count
                    )
                } else {
                    format!(
                        "Includes HTML component templates ({} validation warning(s)). GPUI applies colors, fonts, backgrounds, icons, and sounds with native controls.",
                        inspection.component_problems_count
                    )
                }
            } else {
                t.tr(
                    "Includes custom HTML component templates. GPUI applies colors, fonts, backgrounds, icons, and sounds with native controls.",
                    "此主题包含自定义 HTML 组件模板。GPUI 会应用配色、字体、背景、图标与提示音并保持原生控件。",
                )
                .to_owned()
            };
            card = card.child(note(t, extra));
        }
        if !inspection.unsupported.is_empty() {
            card = card.child(paint::always_protected(|| {
                unsupported(t, &inspection.unsupported)
            }));
        }

        if let Some(target) = target {
            let target_use = target.clone();
            let target_keep = target;
            card = card.child(
                row()
                    .justify_end()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(action(
                        t,
                        "theme-inspect-install-only",
                        t.tr("Install only", "仅安装"),
                        locked,
                        cx,
                        move |this, cx| match &target_keep {
                            InspectionTarget::Github(url) => {
                                this.install_github_theme(url, false, cx)
                            }
                            InspectionTarget::Local(path) => {
                                this.install_local_theme(path, false, cx)
                            }
                        },
                    ))
                    .child(secondary(
                        t,
                        action(
                            t,
                            "theme-inspect-install-use",
                            t.setting("marketplace:themes.installAndUse"),
                            locked,
                            cx,
                            move |this, cx| match &target_use {
                                InspectionTarget::Github(url) => {
                                    this.install_github_theme(url, true, cx)
                                }
                                InspectionTarget::Local(path) => {
                                    this.install_local_theme(path, true, cx)
                                }
                            },
                        ),
                    )),
            );
        }

        card
    }

    pub(crate) fn theme_listing_actions(
        &self,
        listing: &str,
        version: Option<&str>,
        cx: &mut Context<Workbench>,
    ) -> Div {
        let status = self.theme_listing_state(listing, version);
        let t = self.theme;
        let locked = status.busy;
        let mut buttons = row().gap(px(6.)).flex_wrap().items_center();

        if let Some(id) = status.installed_id.clone() {
            if status.update_available {
                let listing_id = listing.to_owned();
                let label = match status.offered_version.as_deref() {
                    Some(ver) if !ver.is_empty() => {
                        format!("{} · v{ver}", t.setting("marketplace:themes.update"))
                    }
                    _ => t.setting("marketplace:themes.update").to_owned(),
                };
                buttons = buttons.child(secondary(
                    t,
                    action(
                        t,
                        "theme-update-listing",
                        &label,
                        locked || status.cloud_off,
                        cx,
                        move |this, cx| this.install_theme_listing(&listing_id, true, false, cx),
                    ),
                ));
            }
            if status.in_use {
                buttons = buttons.child(
                    row()
                        .gap(px(4.))
                        .px(px(6.))
                        .text_size(px(12.5))
                        .text_color(t.c("shell-muted"))
                        .child(icon("Tick02Icon", 14., t.c("shell-muted")))
                        .child(t.setting("marketplace:themes.inUse")),
                );
            } else {
                let listing_id = listing.to_owned();
                buttons = buttons.child(secondary(
                    t,
                    action(
                        t,
                        "theme-use-listing",
                        t.setting("marketplace:themes.use"),
                        locked,
                        cx,
                        move |this, cx| {
                            this.use_installed_theme_listing(&listing_id, cx);
                        },
                    ),
                ));
            }
            buttons = buttons.child(action(
                t,
                "theme-view-installed",
                t.setting("marketplace:themes.manageInstalled"),
                locked,
                cx,
                move |this, cx| {
                    this.clear_theme_listing_preview();
                    this.close_live_market_detail(cx);
                    this.live_market.space = Some(MarketSpace::Installed);
                    this.live_market.installed_filter = Some(InstalledFilter::Themes);
                    this.configure_theme(Some(id.clone()), cx)
                },
            ));
            if !status.update_available {
                let listing_id = listing.to_owned();
                let recover = self.settings.appearance.themes.active.manifest.fallback;
                buttons = buttons.child(action(
                    t,
                    "theme-reinstall-listing",
                    t.setting("marketplace:themes.reinstall"),
                    locked || status.cloud_off,
                    cx,
                    move |this, cx| this.install_theme_listing(&listing_id, !recover, recover, cx),
                ));
            }
            return buttons;
        }

        let listing_id = listing.to_owned();
        buttons.child(secondary(
            t,
            action(
                t,
                "theme-install-listing",
                t.setting("marketplace:themes.installAndUse"),
                locked || status.cloud_off,
                cx,
                move |this, cx| this.install_theme_listing(&listing_id, false, true, cx),
            ),
        ))
    }

    pub(crate) fn theme_listing_notice(&self, cx: &mut Context<Workbench>) -> Div {
        let t = self.theme;
        let state = &self.settings.appearance.themes;
        let mut view = col().gap(px(8.));
        if !(self.settings.use_kettu_cloud || self.settings.marketplace_catalog) {
            view = view.child(note(t, t.setting("marketplace:themes.cloudOffNote")));
        }
        if let Some(confirm) = &state.manager.confirm {
            view = view.child(paint::always_protected(|| confirmation(t, confirm, cx)));
        }
        if let Some(error) = &state.error {
            view = view.child(paint::always_protected(|| {
                note(t, error.clone()).text_color(t.c("danger"))
            }));
        }
        if state.pending.is_some() && state.request != RequestKind::ListingPreview {
            view = view.child(note(t, t.setting("marketplace:themes.tweaks.saving")))
        }
        view
    }

    pub(crate) fn show_theme_library(&mut self, cx: &mut Context<Workbench>) {
        self.settings.appearance.themes.manager = Manager::default();
        self.refresh_native_themes(cx)
    }

    pub(crate) fn render_installed_themes(
        &self,
        query: &str,
        compact: bool,
        cx: &mut Context<Workbench>,
    ) -> Div {
        let t = self.theme;
        let state = &self.settings.appearance.themes;
        let manifest = &state.active.manifest;
        let mut body = col().w_full().min_w_0().gap(px(12.));
        if let Some(confirm) = &state.manager.confirm {
            body = body.child(paint::always_protected(|| confirmation(t, confirm, cx)));
        }
        if let Some(error) = &state.error {
            body = body.child(paint::always_protected(|| {
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(t.c("bg-surface"))
                    .child(note(t, error.clone()).text_color(t.c("danger")))
                    .child(action(
                        t,
                        "themes-retry",
                        t.tr("Retry", "重试"),
                        state.locked(),
                        cx,
                        |this, cx| this.refresh_native_themes(cx),
                    ))
            }));
        }
        if state.recovery.reason.is_some() {
            return body.child(note(t, t.setting("common:themeRecovery.title")));
        }
        if manifest.installed.is_empty() {
            return body.when(state.pending.is_some(), |el| {
                el.child(note(t, t.tr("Loading themes…", "正在载入主题…")))
            });
        }
        if manifest.fallback || manifest.failed_count > 0 {
            body = body.child(paint::always_protected(|| {
                let message = if manifest.fallback {
                    t.setting("marketplace:themes.loadFailedAttentionNote")
                        .to_owned()
                } else {
                    format!(
                        "{} ({})",
                        t.setting("marketplace:themes.loadFailedMarker"),
                        manifest.failed_count
                    )
                };
                row()
                    .p(px(12.))
                    .flex_wrap()
                    .rounded(px(8.))
                    .bg(t.c("bg-surface"))
                    .gap(px(8.))
                    .child(note(t, message).text_color(t.c("danger")))
                    .child(use_builtin(t, state.locked(), cx))
            }));
        }
        if !compact {
            if !(self.settings.use_kettu_cloud || self.settings.marketplace_catalog) {
                body = body.child(note(t, t.setting("marketplace:themes.cloudOffNote")))
            }
            if !manifest.unsupported.is_empty() {
                body = body.child(paint::always_protected(|| {
                    unsupported(t, &manifest.unsupported)
                }))
            }
            if let Some(id) = &state.manager.configure
                && let Some(entry) = manifest.installed.iter().find(|e| e.id == *id)
            {
                return body.child(options::configure(t, &self.settings, entry, cx));
            }
        }
        let entries: Vec<_> = manifest
            .installed
            .iter()
            .filter(|entry| {
                query.is_empty()
                    || [
                        Some(&entry.name),
                        entry.author.as_ref(),
                        entry.description.as_ref(),
                        entry.plugin.as_ref(),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|value| value.to_lowercase().contains(query))
            })
            .collect();
        let mut header = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(8.))
            .child(
                row()
                    .gap(px(8.))
                    .child(heading(
                        t,
                        t.setting("marketplace:themes.home.backToThemes"),
                    ))
                    .child(note(t, entries.len().to_string())),
            );
        if compact {
            header = header.child(action(
                t,
                "themes-mix-open",
                t.setting("marketplace:themes.customizeMix"),
                state.locked(),
                cx,
                |this, cx| {
                    this.live_market.installed_filter = Some(InstalledFilter::Themes);
                    this.show_theme_library(cx);
                },
            ));
        } else {
            header = header.child(secondary(
                t,
                action(
                    t,
                    "themes-install",
                    t.setting("marketplace:themes.installFromFile"),
                    state.locked(),
                    cx,
                    |this, cx| this.set_theme_menu(Some("install".into()), cx),
                ),
            ));
        }
        body = body.child(header);
        if !compact && state.manager.menu.as_deref() == Some("install") {
            body = body.child(
                panel(t)
                    .p(px(5.))
                    .child(
                        action(
                            t,
                            "themes-add-file",
                            t.setting("marketplace:themes.installFileOption"),
                            state.locked(),
                            cx,
                            |this, cx| this.choose_theme_package(false, cx),
                        )
                        .justify_start(),
                    )
                    .child(
                        action(
                            t,
                            "themes-add-folder",
                            t.setting("marketplace:themes.installFolderOption"),
                            state.locked(),
                            cx,
                            |this, cx| this.choose_theme_package(true, cx),
                        )
                        .justify_start(),
                    )
                    .child(
                        action(
                            t,
                            "themes-inspect-file",
                            t.tr(
                                "Check local theme file compatibility…",
                                "检查本地主题文件兼容性…",
                            ),
                            state.locked(),
                            cx,
                            |this, cx| this.choose_local_theme_to_inspect(false, cx),
                        )
                        .justify_start(),
                    )
                    .child(
                        action_with_window(
                            t,
                            "themes-add-github",
                            t.tr("Install from GitHub…", "从 GitHub 安装…"),
                            state.locked(),
                            cx,
                            |this, window, cx| this.open_github_theme_installer(window, cx),
                        )
                        .justify_start(),
                    ),
            );
        }
        if !compact && let Some(github) = &state.manager.github_input {
            let current_url = github.input.read(cx).value().trim().to_owned();
            let composing = github.input.read(cx).is_composing();
            let can_submit = !state.locked() && !composing && !current_url.is_empty();
            let check_url = current_url.clone();
            let install_url = current_url;
            body = body.child(
                panel(t)
                    .p(px(14.))
                    .gap(px(10.))
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.))
                            .child(heading(
                                t,
                                t.tr("Install theme from GitHub", "从 GitHub 安装主题"),
                            ))
                            .child(action(
                                t,
                                "themes-github-close",
                                t.tr("Cancel", "取消"),
                                false,
                                cx,
                                |this, cx| {
                                    this.settings.appearance.themes.manager.github_input = None;
                                    this.clear_theme_inspection();
                                    cx.notify();
                                },
                            )),
                    )
                    .child(note(
                        t,
                        t.tr(
                            "Enter a GitHub repository URL, subfolder URL, or owner/repo containing a Kettu theme.",
                            "输入包含 Kettu 主题的 GitHub 仓库地址、子目录链接或 owner/repo。",
                        ),
                    ))
                    .child(
                        row()
                            .w_full()
                            .h(px(34.))
                            .px(px(10.))
                            .rounded(px(8.))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .child(
                                Input::new(&github.input)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .disabled(state.locked())
                                    .px_0()
                                    .py_0()
                                    .w_full(),
                            ),
                    )
                    .child(
                        row()
                            .justify_end()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(action(
                                t,
                                "themes-github-check",
                                t.tr("Check compatibility", "检查兼容性"),
                                !can_submit,
                                cx,
                                move |this, cx| this.inspect_github_theme(&check_url, cx),
                            ))
                            .child(secondary(
                                t,
                                action(
                                    t,
                                    "themes-github-install",
                                    t.setting("marketplace:themes.installAndUse"),
                                    !can_submit,
                                    cx,
                                    move |this, cx| {
                                        this.install_github_theme(&install_url, true, cx)
                                    },
                                ),
                            )),
                    ),
            );
        }
        if !compact
            && (state.manager.inspection.is_some()
                || state.manager.inspection_error.is_some()
                || (state.request == RequestKind::Inspect && state.pending.is_some()))
        {
            body = body.child(self.render_theme_inspection_card(cx));
        }
        if entries.is_empty() {
            body = body.child(note(t, t.tr("No matching themes", "没有匹配的主题")))
        } else {
            let mut list = panel(t);
            for (index, entry) in entries.iter().enumerate() {
                let update = entry
                    .listing_id
                    .as_deref()
                    .zip(entry.listing_version.as_deref())
                    .and_then(|(id, version)| self.theme_update_target(id, version));
                list = list.child(theme_row(t, state, entry, index, compact, update, cx));
            }
            body = body.child(list)
        }
        if !compact && query.is_empty() {
            body = body.child(options::mix(t, state, cx))
        }
        body
    }
}

fn use_builtin(t: Theme, locked: bool, cx: &mut Context<Workbench>) -> Stateful<Div> {
    secondary(
        t,
        action(
            t,
            "themes-use-builtin",
            t.setting("appearance.theme.useBuiltIn"),
            locked,
            cx,
            |this, cx| this.send_theme_action(json!({"action":"themeChoose","id":"kettu"}), cx),
        ),
    )
}

fn unsupported(t: Theme, items: &[String]) -> Div {
    let parts = items
        .iter()
        .map(|code| match code.as_str() {
            "css" => t.tr("Some CSS rules", "部分 CSS 规则"),
            "material" => t.tr("Window material", "窗口材质"),
            "video" => t.tr("Video background", "视频背景"),
            "gradient" => t.tr("Gradients (solid fallback)", "渐变（使用纯色）"),
            "styleTokens" => t.tr("Some component styles", "部分组件样式"),
            "image" => t.tr("Unreadable or oversized images", "无法读取或过大的图片"),
            "font" => t.tr("Unsupported fonts", "不支持的字体"),
            "animation" => t.tr("Oversized animation (first frame)", "大幅动图（仅首帧）"),
            "avif" => "AVIF",
            "code" => t.tr("Custom syntax coloring", "自定义语法高亮"),
            "htmlComponents" => t.tr(
                "Custom HTML component templates (GPUI uses native controls)",
                "自定义 HTML 组件模板（GPUI 使用原生控件）",
            ),
            _ => t.tr("Unsupported resources", "不支持的资源"),
        })
        .collect::<Vec<_>>()
        .join(if t.zh { "、" } else { ", " });
    note(
        t,
        t.setting("appearance.theme.unused")
            .replace("{{list}}", &parts),
    )
    .p(px(10.))
    .bg(t.c("bg-surface"))
    .rounded(px(8.))
    .font_family("Inter")
}

fn confirmation(t: Theme, confirm: &Confirm, cx: &mut Context<Workbench>) -> Div {
    let (title, detail, label, data) = match confirm {
        Confirm::Replace(item) => (
            t.setting("appearance.theme.replaceTitle")
                .replace("{{name}}", &item.installed_name),
            t.setting("appearance.theme.replaceDescription")
                .replace("{{name}}", &item.name),
            t.setting("appearance.theme.replace"),
            json!({"action":"themeReplace","token":item.token,"confirmed":true}),
        ),
        Confirm::Remove(id, name) => (
            t.setting("appearance.theme.removeTitle")
                .replace("{{name}}", name),
            t.setting("appearance.theme.removeDescription").into(),
            t.setting("appearance.theme.removeConfirm"),
            json!({"action":"themeRemove","id":id,"confirmed":true}),
        ),
        Confirm::Reset(id, name) => (
            t.setting("marketplace:themes.home.resetDefaults").into(),
            name.clone(),
            t.setting("marketplace:themes.home.resetDefaults"),
            json!({"action":"themeReset","id":id,"confirmed":true}),
        ),
    };
    panel(t)
        .font_family("Inter")
        .p(px(14.))
        .gap(px(6.))
        .child(heading(t, title))
        .child(note(t, detail))
        .child(
            row()
                .justify_end()
                .gap(px(8.))
                .child(action(
                    t,
                    "theme-confirm-cancel",
                    t.tr("Cancel", "取消"),
                    false,
                    cx,
                    |this, cx| {
                        this.settings.appearance.themes.manager.confirm = None;
                        cx.notify()
                    },
                ))
                .child(
                    secondary(
                        t,
                        action(
                            t,
                            "theme-confirm-apply",
                            label,
                            false,
                            cx,
                            move |this, cx| {
                                this.settings.appearance.themes.manager.confirm = None;
                                this.send_theme_action(data.clone(), cx)
                            },
                        ),
                    )
                    .text_color(t.c("danger")),
                ),
        )
}

fn theme_row(
    t: Theme,
    state: &NativeThemes,
    entry: &Entry,
    index: usize,
    compact: bool,
    update: Option<String>,
    cx: &mut Context<Workbench>,
) -> Div {
    let active = entry.id == state.active.manifest.chosen && !state.active.manifest.fallback;
    let locked = state.locked();
    let configure = |id: String| {
        move |this: &mut Workbench, cx: &mut Context<Workbench>| {
            if compact {
                this.live_market.installed_filter = Some(InstalledFilter::Themes)
            }
            this.configure_theme(Some(id.clone()), cx)
        }
    };
    let mut actions = row().flex_wrap().justify_end().gap(px(5.));
    if active {
        actions = actions.child(
            row()
                .gap(px(3.))
                .text_color(t.c("shell-muted"))
                .text_size(px(12.))
                .child(icon("Tick02Icon", 14., t.c("shell-muted")))
                .child(t.setting("marketplace:themes.inUse")),
        );
    } else {
        let id = entry.id.clone();
        actions = actions.child(secondary(
            t,
            action(
                t,
                ("theme-use", index),
                t.setting("marketplace:themes.use"),
                locked,
                cx,
                move |this, cx| this.send_theme_action(json!({"action":"themeChoose","id":id}), cx),
            ),
        ));
    }
    if let (Some(offered), Some(listing)) = (update, entry.listing_id.as_ref()) {
        let label = format!("{} · {offered}", t.setting("marketplace:themes.update"));
        let listing = listing.clone();
        actions = actions.child(secondary(
            t,
            action(
                t,
                ("theme-update", index),
                &label,
                locked,
                cx,
                move |this, cx| this.install_theme_listing(&listing, true, false, cx),
            ),
        ));
    }
    actions = actions.child(action(
        t,
        ("theme-settings", index),
        t.setting("marketplace:themes.configure"),
        locked,
        cx,
        configure(entry.id.clone()),
    ));
    actions = actions
        .child(menu::trigger(t, state, entry, index, cx))
        .child(icon("ArrowRight01Icon", 15., t.c("shell-faint")));
    let open = configure(entry.id.clone());
    col()
        .relative()
        .min_h(px(60.))
        .when(index > 0, |el| {
            el.child(
                div()
                    .absolute()
                    .left(px(66.))
                    .right_0()
                    .top_0()
                    .h(px(0.5))
                    .bg(t.c("border-subtle")),
            )
        })
        .child(
            row()
                .id(("theme-row", index))
                .role(Role::Button)
                .aria_label(entry.name.clone())
                .w_full()
                .pl(px(14.))
                .pr(px(12.))
                .py(px(10.))
                .flex_wrap()
                .gap(px(12.))
                .justify_between()
                .when(!locked, |el| {
                    el.cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|style| style.bg(t.c("control-on-tint")))
                        .hover(|style| style.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| open(this, cx)))
                })
                .child(
                    row()
                        .min_w(px(156.))
                        .flex_1()
                        .gap(px(12.))
                        .child(
                            crate::ui::test_target(row(), &format!("inspect-theme-{index}"))
                                .child(swatch(t, entry)),
                        )
                        .child(
                            col()
                                .min_w_0()
                                .flex_1()
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .child(
                                            heading(t, entry.name.clone())
                                                .text_size(px(t.ui))
                                                .line_height(px(20.))
                                                .truncate(),
                                        )
                                        .when(entry.tweaked, |el| {
                                            el.child(note(
                                                t,
                                                t.setting("marketplace:themes.configuredBadge"),
                                            ))
                                        })
                                        .when(entry.has_components, |el| {
                                            el.child(note(
                                                t,
                                                t.tr("HTML components", "含 HTML 组件"),
                                            ))
                                        })
                                        .when(!entry.contrast.is_empty(), |el| {
                                            el.child(preview::contrast(t, entry, index))
                                        }),
                                )
                                .child(metadata(t, entry)),
                        ),
                )
                .child(actions),
        )
}
