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
use gpui::{PathPromptOptions, SharedString, rgba};
use preview::{metadata, swatch};
use wire::Entry;

#[derive(Default)]
pub(super) struct Manager {
    configure: Option<String>,
    menu: Option<String>,
    picking: Option<Arc<()>>,
    edit_dark: Option<bool>,
    preview: Option<Package>,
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
    Update {
        listing: String,
        name: String,
        installed: String,
        offered: String,
    },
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
    pub(super) fn clear_css(&mut self) {
        self.css = None;
    }

    pub(super) fn reconcile(&mut self, manifest: &wire::Manifest) {
        self.menu = None;
        self.confirm = None;
        self.picking = None;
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

    pub(crate) fn theme_listing_actions(
        &self,
        listing: &str,
        version: Option<&str>,
        cx: &mut Context<Workbench>,
    ) -> Div {
        let state = &self.settings.appearance.themes;
        let t = self.theme;
        let locked = state.locked() || state.active.manifest.generation == 0;
        let item = state
            .active
            .manifest
            .installed
            .iter()
            .find(|row| row.listing_id.as_deref() == Some(listing));
        let mut buttons = row().gap(px(6.)).flex_wrap();
        if let Some(entry) = item {
            let id = entry.id.clone();
            buttons = buttons.child(action(
                t,
                "theme-view-installed",
                t.setting("marketplace:themes.manageInstalled"),
                locked,
                cx,
                move |this, cx| {
                    this.close_live_market_detail(cx);
                    this.live_market.space = Some(MarketSpace::Installed);
                    this.live_market.installed_filter = Some(InstalledFilter::Themes);
                    this.configure_theme(Some(id.clone()), cx)
                },
            ));
        }
        let update = item.is_some();
        let label = if let Some(entry) = item {
            if entry.listing_version.as_deref() == version {
                t.setting("marketplace:themes.reinstall")
            } else {
                t.setting("marketplace:themes.update")
            }
        } else {
            t.setting("marketplace:themes.installAndUse")
        };
        let data = json!({"action":"themeInstall","listingId":listing,"confirmed":true,"update":update,"use":!update});
        buttons.child(secondary(
            t,
            action(
                t,
                "theme-install-listing",
                label,
                locked,
                cx,
                move |this, cx| this.send_theme_action(data.clone(), cx),
            ),
        ))
    }

    pub(crate) fn theme_listing_notice(&self, cx: &mut Context<Workbench>) -> Div {
        let t = self.theme;
        let state = &self.settings.appearance.themes;
        let mut view = col().gap(px(8.));
        if let Some(confirm) = &state.manager.confirm {
            view = view.child(paint::protected(|| confirmation(t, confirm, cx)));
        }
        if let Some(error) = &state.error {
            view = view.child(paint::protected(|| {
                note(t, error.clone()).text_color(t.c("danger"))
            }));
        }
        if state.pending.is_some() {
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
            body = body.child(paint::protected(|| confirmation(t, confirm, cx)));
        }
        if let Some(error) = &state.error {
            body = body.child(paint::protected(|| {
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
            body = body.child(paint::protected(|| {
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
            if !self.settings.use_kettu_cloud {
                body = body.child(note(t, t.setting("marketplace:themes.cloudOffNote")))
            }
            if !manifest.unsupported.is_empty() {
                body = body.child(paint::protected(|| unsupported(t, &manifest.unsupported)))
            }
            if let Some(id) = &state.manager.configure
                && let Some(entry) = manifest.installed.iter().find(|e| e.id == *id)
            {
                return body.child(options::configure(t, state, entry, cx));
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
                    ),
            );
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
        Confirm::Update {
            listing,
            name,
            installed,
            offered,
        } => (
            t.setting("marketplace:themes.update").into(),
            format!("{name} · {installed} → {offered}"),
            t.setting("marketplace:themes.update"),
            json!({
                "action":"themeInstall", "listingId":listing, "confirmed":true,
                "update":true, "use":false,
                "reviewed":{"installed":installed,"offered":offered}
            }),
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
                    .when(!matches!(confirm, Confirm::Update { .. }), |el| {
                        el.text_color(t.c("danger"))
                    }),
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
    if let (Some(offered), Some(listing), Some(installed)) = (
        update,
        entry.listing_id.as_ref(),
        entry.listing_version.as_ref(),
    ) {
        let label = format!("{} · {offered}", t.setting("marketplace:themes.update"));
        let confirm = Confirm::Update {
            listing: listing.clone(),
            name: entry.name.clone(),
            installed: installed.clone(),
            offered,
        };
        actions = actions.child(secondary(
            t,
            action(
                t,
                ("theme-update", index),
                &label,
                locked,
                cx,
                move |this, cx| this.confirm_theme_change(confirm.clone(), cx),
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
