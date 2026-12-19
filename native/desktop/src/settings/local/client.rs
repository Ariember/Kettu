//! Connection management and link preferences share the desktop profile.
//! The first-visit list stays separate from system browser site data.
mod connection;
use gpui::{Context, Div, FontWeight, Stateful, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;

use crate::{
    Workbench,
    links::{Engine, IdleDetach, OpenLinksIn},
    settings::controls::{
        card, css_shadow, first_group_head, ghost_btn, group_head, inline_select_menu, page_header,
        secondary_btn, segmented_small, segmented_when, select_trigger, setting_block_row,
        setting_row, switch_btn,
    },
    ui::{Theme, col, icon, row},
};

use super::controls::{browser_extension_links, open_public_url};

fn browser_item(
    this: &Workbench,
    slot: (&'static str, bool),
    glyph: &'static str,
    title: &'static str,
    hint: impl Into<gpui::SharedString>,
    action: impl IntoElement,
) -> Stateful<Div> {
    let t = this.theme;
    let state = this.settings.row_state();
    let (key, first) = slot;
    let hint: gpui::SharedString = hint.into();
    let label = row()
        .when(!state.narrow, |label| label.flex_1())
        .min_w_0()
        .gap(px(12.))
        .child(
            row()
                .size(px(24.))
                .justify_center()
                .flex_shrink_0()
                .child(icon(glyph, 18., t.c("shell-muted"))),
        )
        .child(
            col()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .truncate()
                        .text_size(px(t.ui))
                        .line_height(px(20.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(title),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(16.))
                        .text_color(t.c("shell-muted"))
                        .child(hint),
                ),
        );
    let content = if state.narrow {
        col()
            .gap(px(10.))
            .px(px(14.))
            .py(px(12.))
            .child(label)
            .child(row().flex_wrap().child(action))
    } else {
        row()
            .min_h(px(60.))
            .py(px(10.))
            .pl(px(16.))
            .pr(px(12.))
            .gap(px(12.))
            .child(label)
            .child(div().flex_shrink_0().child(action))
    };
    state.apply(content.id(key), key, t, first, title)
}

fn extension_download(this: &Workbench, cx: &mut Context<Workbench>) -> Stateful<Div> {
    let t = this.theme;
    let auto = this.settings.browser.default_engine == Engine::Autoconnect;
    let data = &this.live_settings.browser_connection.snapshot;
    let update = data
        .updates
        .as_ref()
        .filter(|_| !auto && !data.profiles.is_empty());
    let offer = update.and_then(|u| u.offer());
    let (guide, download) = browser_extension_links(t.zh);
    let link = |id: &'static str,
                label: &'static str,
                glyph: &'static str,
                url: &'static str,
                primary: bool| {
        let ink = if primary {
            t.c("control-on")
        } else {
            t.c("text-secondary")
        };
        row()
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(label)
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .h(px(28.))
            .rounded(px(7.))
            .gap(px(6.))
            .px(px(10.))
            .text_size(px(t.ui))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink)
            .when(primary, |button| {
                button
                    .bg(t.c("shell-accent-soft"))
                    .border(px(0.5))
                    .border_color(t.c("control-on").opacity(0.18))
            })
            .hover(move |style| {
                style.bg(if primary {
                    ink.opacity(0.14)
                } else {
                    t.c("shell-hover")
                })
            })
            .focus_visible(move |style| {
                style.shadow(vec![
                    css_shadow(0., 0., t.c("focus-ring-color")).spread_radius(px(1.5)),
                ])
            })
            .on_click(cx.listener(move |this, _, _, cx| open_public_url(this, url, cx)))
            .child(icon(glyph, 14., ink))
            .child(label)
    };
    let mut controls = row().flex_wrap().gap(px(6.)).child(link(
        "browser-extension-guide",
        t.setting("browser.engine.extensionSetupGuide"),
        "BookOpen01Icon",
        guide,
        false,
    ));
    if let Some(version) = offer {
        let label = t
            .setting("browser.engine.updateToVersion")
            .replace("{{version}}", version);
        controls = controls.child(crate::settings::controls::primary_btn(
            t,
            "browser-ext-offer",
            &label,
            None,
            cx,
            |app, window, cx| app.open_browser_update(None, window, cx),
        ));
    } else {
        controls = controls.child(link(
            "browser-extension-download",
            t.setting("browser.engine.downloadExtension"),
            "ArrowUpRight01Icon",
            download,
            !auto,
        ));
    }
    browser_item(
        this,
        ("extension-download", false),
        "PuzzleIcon",
        t.setting("browser.engine.extensionDownloadTitle"),
        if let Some(version) = offer {
            t.setting("browser.engine.extensionUpdateAvailableHint")
                .replace("{{version}}", version)
        } else if let Some(version) = update.and_then(|u| u.current()) {
            t.setting("browser.engine.extensionUpToDateVersion")
                .replace("{{version}}", version)
        } else if auto {
            t.setting("browser.engine.extensionDownloadAutoconnectHint")
                .to_owned()
        } else if !data.profiles.is_empty() {
            t.setting("browser.engine.extensionDownloadConnectedHint")
                .to_owned()
        } else {
            t.setting("browser.engine.extensionDownloadHint").to_owned()
        },
        controls,
    )
}

fn unavailable_action(t: Theme, id: &'static str, label: &'static str) -> Stateful<Div> {
    let reason = t.tr(
        "This action requires the built-in browser.",
        "此操作需要内置浏览器。",
    );
    row()
        .id(id)
        .aria_label(format!("{label}. {reason}"))
        .tooltip(move |window, cx| Tooltip::new(reason).build(window, cx))
        .flex_none()
        .h(px(28.))
        .px(px(10.))
        .rounded(px(7.))
        .text_size(px(t.ui))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-muted"))
        .bg(t.c("shell-card"))
        .shadow(vec![
            css_shadow(0., 0., t.c("border-subtle")).spread_radius(px(0.5)),
            css_shadow(1., 2., t.c("canvas-ink").opacity(0.05)),
        ])
        .child(label)
}

fn engine(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let prefs = this.settings.browser;
    card(t, false)
        .child(setting_row(
            t,
            "default-engine",
            this.settings.row_state(),
            true,
            t.setting("browser.engine.defaultName"),
            Some(t.setting("browser.engine.defaultDescription")),
            segmented_small(
                t,
                "seg-browser-engine",
                prefs.default_engine,
                &[
                    (Engine::Builtin, t.setting("browser.engine.modes.builtin")),
                    (
                        Engine::Extension,
                        t.setting("browser.engine.modes.extension"),
                    ),
                    (
                        Engine::Autoconnect,
                        t.setting("browser.engine.modes.autoconnect"),
                    ),
                ],
                cx,
                |this, engine, _, cx| {
                    this.settings.browser.default_engine = engine;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ))
        .map(|card| connection::rows(this, card, cx))
        .child(
            row()
                .items_start()
                .gap(px(8.))
                .py(px(10.))
                .px(px(16.))
                .border_t(px(1.))
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-sidebar"))
                .child(div().pt(px(2.)).flex_shrink_0().child(icon(
                    "InformationCircleIcon",
                    14.,
                    t.c("text-secondary"),
                )))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(18.))
                        .text_color(t.c("text-secondary"))
                        .child(t.setting("browser.engine.chromiumNote")),
                ),
        )
}

fn safety(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let prefs = this.settings.browser;
    let options = [
        (
            IdleDetach::Immediate,
            t.setting("browser.externalSafety.idleDetach.immediate"),
            None,
        ),
        (
            IdleDetach::Minute,
            t.setting("browser.externalSafety.idleDetach.60s"),
            None,
        ),
        (
            IdleDetach::FiveMinutes,
            t.setting("browser.externalSafety.idleDetach.5m"),
            None,
        ),
        (
            IdleDetach::Manual,
            t.setting("browser.externalSafety.idleDetach.manual"),
            None,
        ),
    ];
    let selected = options
        .iter()
        .find(|(mode, _, _)| *mode == prefs.idle_detach)
        .unwrap()
        .1;
    card(t, false)
        .child(setting_row(
            t,
            "isolate-tabs",
            this.settings.row_state(),
            true,
            t.setting("browser.externalSafety.isolateTabs.name"),
            Some(t.setting("browser.externalSafety.isolateTabs.description")),
            switch_btn(
                t,
                "sw-browser-isolate",
                prefs.isolate_tabs,
                false,
                cx,
                |this, _, cx| {
                    this.settings.browser.isolate_tabs = !this.settings.browser.isolate_tabs;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ))
        .child(setting_row(
            t,
            "idle-detach",
            this.settings.row_state(),
            false,
            t.setting("browser.externalSafety.idleDetach.name"),
            Some(t.setting("browser.externalSafety.idleDetach.description")),
            select_trigger(
                t,
                "menu-browser-idle",
                this.settings.open_menu,
                None,
                selected,
                cx,
            ),
        ))
        .when(this.settings.open_menu == Some("menu-browser-idle"), |d| {
            d.child(inline_select_menu(
                t,
                "menu-browser-idle-opt",
                prefs.idle_detach,
                &options,
                cx,
                |this, mode, _, cx| {
                    this.settings.browser.idle_detach = mode;
                    this.sync_live_settings(cx);
                },
            ))
        })
}

fn remove_site(this: &mut Workbench, site: &str, cx: &mut Context<Workbench>) {
    if this.live_settings.removing_link_site.is_some() || !this.settings.browser_sites.remove(site)
    {
        return;
    }
    if this.live.is_some() {
        this.live_settings.removing_link_site = Some(site.into());
        this.sync_live_settings(cx);
    } else {
        this.forget_site_visits(site, cx);
        this.notice(
            this.theme
                .setting("browser.rememberedSites.removed")
                .replace("{{site}}", site),
            cx,
        );
    }
    cx.notify();
}

fn links(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let browser = this
        .links
        .default_browser_name()
        .unwrap_or(t.setting("browser.openLinksIn.defaultBrowser"));
    let rows = this.settings.row_state();
    let sites = &this.settings.browser_sites;
    let mut block = card(t, false)
        .child(setting_row(
            t, "open-links-in", rows, true,
            t.setting("browser.openLinksIn.name"),
            Some(t.tr(
                "Where links in agent replies open. Choose Ask to confirm each link unless you remember a site.",
                "智能体回复中的链接在哪里打开。选择“每次询问”后，打开未记住的站点时都会先询问。",
            )),
            segmented_when(
                t, "seg-open-links-in", this.settings.browser_open_links_in,
                &[
                    (OpenLinksIn::Browser, browser),
                    (OpenLinksIn::Session, t.setting("browser.openLinksIn.session")),
                    (OpenLinksIn::Ask, t.setting("browser.openLinksIn.ask")),
                ],
                |mode| mode != OpenLinksIn::Session,
                cx,
                |this, mode, _, cx| {
                    this.settings.browser_open_links_in = mode;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ))
        .child(setting_row(
            t, "confirm-links", rows, false,
            t.setting("browser.confirmLinks.name"),
            Some(t.setting("browser.confirmLinks.description")),
            switch_btn(
                t, "sw-confirm-links", this.settings.browser_confirm_links, false, cx,
                |this, _, cx| {
                    this.settings.browser_confirm_links = !this.settings.browser_confirm_links;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ));
    if !sites.is_empty() {
        let busy = this.live_settings.removing_link_site.is_some();
        let mut list = col()
            .w_full()
            .rounded(px(8.))
            .bg(t.c("shell-hover"))
            .px(px(10.));
        for (i, (site, session)) in sites.entries().enumerate() {
            let key = site.to_owned();
            let remove = t.setting("browser.rememberedSites.remove");
            list = list.child(
                row()
                    .w_full()
                    .min_h(px(36.))
                    .gap(px(10.))
                    .when(i != 0, |d| {
                        d.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui))
                            .child(site.to_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(
                                if session {
                                    t.setting("browser.openLinksIn.session")
                                } else {
                                    browser
                                }
                                .to_owned(),
                            ),
                    )
                    .when(busy, |d| {
                        d.child(
                            div()
                                .px(px(8.))
                                .text_size(px(t.ui - 1.))
                                .opacity(0.45)
                                .child(remove),
                        )
                    })
                    .when(!busy, |d| {
                        let button = ghost_btn(
                            t,
                            ("forget-link-site", i),
                            remove,
                            cx,
                            move |this, _, cx| remove_site(this, &key, cx),
                        );
                        #[cfg(feature = "visual-tests")]
                        let button =
                            crate::ui::test_target(div(), &format!("forget-link-site-{i}"))
                                .child(button);
                        d.child(button)
                    }),
            );
        }
        block = block.child(setting_block_row(
            t,
            ("remembered-sites", rows, false),
            (
                t.setting("browser.rememberedSites.name"),
                Some(t.setting("browser.rememberedSites.description")),
            ),
            None,
            list,
        ));
    }
    block
}

fn clear_browsing_data(this: &Workbench, cx: &mut Context<Workbench>) -> Stateful<Div> {
    let t = this.theme;
    let enabled = this.can_clear_site_visits();
    let button = secondary_btn(
        t,
        "browser-clear-data",
        t.setting("browser.clearData.button"),
        None,
        cx,
        move |this, window, cx| {
            if !enabled || !this.can_clear_site_visits() {
                return;
            }
            this.settings.request_confirmation(
                t.setting("browser.clearData.dialogTitle"),
                t.tr(
                    "Kettu will forget previously opened sites on this computer. Your saved link choices and system browser data will remain unchanged.",
                    "Kettu 将清除本机的站点访问记录，保留已记住的链接打开方式和系统浏览器数据。",
                ),
                t.setting("browser.clearData.confirm"),
                window,
                cx,
                |this, _, cx| this.clear_site_visits(cx),
            );
        },
    ).h(px(28.)).when(!enabled, |button| button.opacity(0.5).cursor_default());
    #[cfg(feature = "visual-tests")]
    let button = button.relative().child(
        gpui::canvas(
            |bounds, _, _| {
                crate::visual_tests::record_target("browser-clear-data", bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    );
    button
}

pub(in crate::settings) fn browser(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    this.load_default_browser(cx);
    this.ensure_browser_connection(cx);
    let t = this.theme;
    col()
        .child(page_header(
            t,
            t.setting("sections.browser"),
            t.setting("pages.browser"),
        ))
        .child(first_group_head(
            t,
            t.setting("browser.groups.engine"),
            None,
            None,
            None,
        ))
        .child(engine(this, cx))
        .child(group_head(
            t,
            t.setting("browser.groups.externalSafety"),
            None,
            None,
            None,
        ))
        .child(safety(this, cx))
        .child(group_head(
            t,
            t.setting("browser.groups.signIns"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(browser_item(
            this,
            ("bring-sign-ins", true),
            "BrowserIcon",
            t.setting("browser.signIns.name"),
            t.setting("browser.signIns.description"),
            unavailable_action(
                t,
                "browser-disabled-sign-ins",
                t.setting("browser.signIns.button"),
            ),
        )))
        .child(group_head(
            t,
            t.setting("browser.groups.links"),
            None,
            None,
            None,
        ))
        .child(links(this, cx))
        .child(group_head(
            t,
            t.setting("browser.groups.siteData"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(browser_item(
            this,
            ("clear-data", true),
            "Delete02Icon",
            t.setting("browser.clearData.name"),
            t.tr(
                "Sites opened from Kettu on this computer, used for first-visit confirmation.",
                "本机从 Kettu 打开过的站点，用于首次访问确认。",
            ),
            clear_browsing_data(this, cx),
        )))
}

pub(super) fn cloud_sync(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    this.render_live_cloud_sync(cx)
}
