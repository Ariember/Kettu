mod settings_routes;
use gpui::{AsyncWindowContext, Entity, Result, point, px};
use std::path::Path;

use super::{
    frame,
    input::{check, key},
};
use crate::{
    Page, Workbench,
    catalog::{MarketSubView, RoutineSubView, WorkflowEntryOrigin},
    composer::ComposerMenu,
};

pub(super) async fn external_link(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    const ADDRESS: &str = "https://docs.example.org/guide#quickstart";
    let draft = cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            let draft = app.composer.value(cx);
            let t = app.theme;
            app.sessions[app.active].append([
                crate::Message::User(t.tr("Where is the guide?", "使用指南在哪里？").into()),
                crate::Message::Assistant(format!(
                    "**`README.md`** [{}]({ADDRESS})",
                    t.tr("Read the guide", "阅读使用指南")
                )),
            ]);
            // Intercept the platform handoff, including any accidental
            // activation while the checks below exercise keyboard focus.
            app.links.intercepted = Some(Vec::new());
            app.settings.browser_confirm_links = true;
            cx.notify();
            draft
        })
    })?;
    frame(dir, "link-source", cx).await?;
    let link = cx
        .update(|_, cx| view.read(cx).thread.visible_link(ADDRESS))?
        .ok_or_else(|| std::io::Error::other("Missing Markdown link under test"))?;
    super::input::click(link, cx).await?;
    check(view, cx, "link opens confirmation", |app, _| {
        app.links.reviewing("example.org", false)
    })?;
    frame(dir, "link-confirm", cx).await?;
    super::controls::hit("link-remember", cx).await?;
    check(view, cx, "link preference is pending", |app, _| {
        app.links.reviewing("example.org", true)
    })?;
    key("escape", cx).await?;
    check(
        view,
        cx,
        "Escape closes only the confirmation",
        |app, cx| !app.links.showing() && app.composer.value(cx) == draft,
    )?;
    super::input::click(link, cx).await?;
    check(
        view,
        cx,
        "cancelling did not remember the site",
        |app, _| app.links.reviewing("example.org", false),
    )?;
    super::controls::hit("link-cancel", cx).await?;
    check(view, cx, "cancel returns to the same draft", |app, cx| {
        !app.links.showing()
            && app.composer.value(cx) == draft
            && app.links.intercepted.as_ref().is_some_and(Vec::is_empty)
    })?;

    super::input::click(link, cx).await?;
    key("shift-tab", cx).await?;
    check(view, cx, "focus moves from Open to Cancel", |app, _| {
        app.links.cancel_selected()
    })?;
    key("tab", cx).await?;
    check(view, cx, "focus moves from Cancel to Open", |app, _| {
        app.links.showing() && !app.links.cancel_selected()
    })?;
    key("shift-tab", cx).await?;
    key("enter", cx).await?;
    check(
        view,
        cx,
        "reverse Tab selects Cancel without opening the site",
        |app, _| !app.links.showing() && app.links.intercepted.as_ref().is_some_and(Vec::is_empty),
    )?;
    super::input::click(link, cx).await?;
    super::controls::hit("link-remember", cx).await?;
    super::controls::hit("link-open", cx).await?;
    const SIBLING: &str = "https://api.example.org/reference";
    cx.update(|window, cx| view.update(cx, |app, cx| app.request_link(SIBLING, window, cx)))?;
    check(
        view,
        cx,
        "explicit preference applies to the site",
        |app, _| {
            !app.links.showing()
                && app
                    .links
                    .intercepted
                    .as_ref()
                    .is_some_and(|v| v == &[ADDRESS, SIBLING])
        },
    )?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.request_link(
                "https://display.invalid@api.example.org/reference",
                window,
                cx,
            )
        })
    })?;
    check(
        view,
        cx,
        "userinfo remains subject to confirmation",
        |app, _| app.links.showing(),
    )?;
    key("enter", cx).await?;
    check(view, cx, "userinfo defaults to Cancel", |app, _| {
        !app.links.showing() && app.links.intercepted.as_ref().is_some_and(|v| v.len() == 2)
    })?;
    Ok(())
}

pub(super) async fn artifact_draft(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let draft = cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.new_session(None, window, cx);
            app.composer.set_value("Q4 review".to_owned(), window, cx);
            app.navigate(Page::Artifacts, window, cx);
            app.active
        })
    })?;
    frame(dir, "artifact-kinds", cx).await?;
    super::controls::hit("new-slide-deck", cx).await?;
    check(
        view,
        cx,
        "artifact type appends to the unsent draft",
        |app, cx| {
            let prompt = app
                .theme
                .tr("Make a slide deck artifact: ", "做一份幻灯片 artifact：");
            app.page == Page::Chat
                && app.active == draft
                && app.composer.value(cx) == format!("Q4 review\n\n{prompt}")
                && app.sessions[draft].messages.is_empty()
                && !app.sessions[draft].running
        },
    )?;
    frame(dir, "artifact-draft", cx).await?;
    key("x", cx).await?;
    check(view, cx, "artifact draft remains focused", |app, cx| {
        app.composer.value(cx).ends_with('x')
    })?;
    Ok(())
}

pub(super) async fn settings(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use crate::settings::SectionId::*;
    key("tab", cx).await?;
    key("enter", cx).await?;
    check(view, cx, "Tab and Enter open Appearance", |app, _| {
        app.settings.section == Appearance
    })?;
    key("shift-tab", cx).await?;
    key("enter", cx).await?;
    check(
        view,
        cx,
        "Shift+Tab and Enter return to General",
        |app, _| app.settings.section == General,
    )?;
    if cx.update(|_, cx| view.read(cx).demo)? {
        super::controls::language_menu(dir, view, cx).await?;
    }
    super::controls::settings_host_menu(dir, view, cx).await?;
    for binding in ["mod-f", "b", "o", "t"] {
        key(binding, cx).await?;
    }
    check(view, cx, "settings search receives text", |app, _| {
        app.settings.search_query() == "bot"
    })?;
    frame(dir, "settings-search", cx).await?;
    key("escape", cx).await?;
    check(view, cx, "first Escape clears settings search", |app, _| {
        app.settings.search_query().is_empty()
            && app.overlay == Some(crate::actions::Overlay::Settings)
    })?;
    key("escape", cx).await?;
    check(
        view,
        cx,
        "second Escape returns to the current settings section",
        |app, _| {
            app.settings.section == General
                && app.overlay == Some(crate::actions::Overlay::Settings)
        },
    )?;
    for binding in [
        "mod-f", "g", "l", "o", "b", "a", "l", "space", "h", "o", "t", "k", "e", "y",
    ] {
        key(binding, cx).await?;
    }
    super::controls::hit("setting-result-shortcut-global-toggle", cx).await?;
    check(
        view,
        cx,
        "search result clears the query and reveals the global hotkey",
        |app, _| {
            app.settings.section == Shortcuts
                && app.settings.search_query().is_empty()
                && app.settings.row_state().flashed == Some("shortcut-global-toggle")
        },
    )?;
    frame(dir, "settings-search-jump", cx).await?;
    // Compare the navigation in document order. Cross-section jumps later
    // in this test intentionally retain the previous navigation scroll.
    for section in [
        Appearance,
        Layout,
        Conversation,
        Notifications,
        Shortcuts,
        Browser,
        Account,
        Hosts,
        Agents,
        Roles,
        Harnesses,
        Providers,
        Memory,
        Workflows,
        Bots,
        Devtools,
        Artifacts,
        Remote,
        SshServers,
        Permissions,
        Storage,
        Advanced,
        Updates,
        About,
        General,
    ] {
        cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                app.settings.open_section(section);
                cx.notify();
            })
        })?;
        let name = format!("settings-{}", format!("{section:?}").to_lowercase());
        frame(dir, &name, cx).await?;
        check(view, cx, &name, |app, _| app.settings.section == section)?;
        if section == About {
            settings_routes::search(dir, view, cx).await?;
        }
        if section == Appearance
            && cx.update(|_, cx| view.read(cx).demo && view.read(cx).live.is_none())?
        {
            settings_routes::appearance(dir, view, cx).await?;
        }
        if section == Workflows && cx.update(|_, cx| view.read(cx).demo)? {
            settings_routes::workflows(dir, view, cx).await?;
        }
        if matches!(
            section,
            Notifications | Account | Browser | General | Agents
        ) && cx.update(|window, cx| {
            view.read(cx).demo && window.viewport_size().height >= gpui::px(560.)
        })? {
            if section == Agents {
                settings_routes::agents_models(dir, view, cx).await?;
            } else if section == Notifications {
                super::controls::client_settings::notifications(dir, view, cx).await?;
            } else if section == Account {
                super::controls::client_settings::cloud_sync(dir, view, cx).await?;
            } else if section == Browser {
                super::controls::client_settings::remembered_sites(dir, view, cx).await?;
            } else {
                super::controls::client_settings::quit_hint(dir, view, cx).await?;
            }
        }
        if section == Shortcuts
            && cx.update(|window, cx| {
                view.read(cx).demo && window.viewport_size().width >= gpui::px(1060.)
            })?
        {
            super::controls::shortcuts(dir, view, cx).await?;
        }
    }
    Ok(())
}

pub(super) async fn menus(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use ComposerMenu::*;
    for menu in [Add, Permission, Model, Host, Project, Slash, Mention] {
        cx.update(|window, cx| {
            view.update(cx, |app, cx| {
                app.composer.focus(window, cx);
                if !matches!(menu, Slash | Mention) {
                    app.toggle_composer_menu(menu, point(px(0.), px(0.)), cx);
                }
            })
        })?;
        // Restoring a draft with set_value intentionally does not emit input events.
        match menu {
            Slash => key("/", cx).await?,
            Mention => key("@", cx).await?,
            _ => {}
        }
        let name = format!("composer-{}", format!("{menu:?}").to_lowercase());
        frame(dir, &name, cx).await?;
        check(view, cx, &name, |app, _| {
            app.composer.open_menu == Some(menu)
        })?;
        key("escape", cx).await?;
        check(view, cx, "Escape closes the composer menu", |app, _| {
            app.composer.open_menu.is_none()
        })?;
        cx.update(|window, cx| {
            view.update(cx, |app, cx| {
                app.composer.set_value(String::new(), window, cx)
            })
        })?;
    }
    Ok(())
}

pub(super) async fn market_search(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use crate::catalog::MarketSpace;

    if super::controls::bounds("market-search-open").is_ok() {
        super::controls::hit("market-search-open", cx).await?;
        frame(dir, "market-compact-search", cx).await?;
        check(view, cx, "The compact header opens search", |app, _| {
            app.catalog.rail_overlay_open
        })?;
        key("escape", cx).await?;
        super::wait_for_frame("market-installed", cx).await?;
    }
    super::controls::hit("market-installed", cx).await?;
    frame(dir, "market-installed", cx).await?;
    check(
        view,
        cx,
        "The Installed tab opens the Marketplace library",
        |app, _| {
            app.catalog.market_space == MarketSpace::Installed
                && matches!(app.catalog.market_view, MarketSubView::Directory)
                && !app.catalog.rail_overlay_open
        },
    )?;
    key("mod-f", cx).await?;
    key("g", cx).await?;
    frame(dir, "market-search", cx).await?;
    check(
        view,
        cx,
        "Marketplace search receives input after navigation",
        |app, cx| {
            app.catalog
                .inputs
                .market_search
                .as_ref()
                .is_some_and(|input| input.read(cx).value().as_str() == "g")
        },
    )?;
    key("escape", cx).await?;
    check(view, cx, "Escape clears Marketplace search", |app, cx| {
        app.catalog
            .inputs
            .market_search
            .as_ref()
            .is_some_and(|input| input.read(cx).value().is_empty())
    })?;
    key("escape", cx).await?;
    check(view, cx, "Escape closes Marketplace search", |app, _| {
        !app.catalog.rail_overlay_open
    })
}

pub(super) async fn catalog(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.navigate(Page::Marketplace, window, cx);
            app.ensure_inputs(window, cx);
            let id = app.catalog.market_items[0].id.to_owned();
            app.catalog.market_view = MarketSubView::ItemDetail(id);
            cx.notify();
        })
    })?;
    frame(dir, "market-detail", cx).await?;
    market_search(dir, view, cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let id = app.catalog.workflows[0].id.clone();
            app.open_workflow_studio(&id, WorkflowEntryOrigin::MarketplaceDirectory, window, cx);
        })
    })?;
    frame(dir, "workflow-editor", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let id = app.catalog.workflows[0].id.clone();
            app.open_workflow_run_preview(
                &id,
                WorkflowEntryOrigin::MarketplaceDirectory,
                window,
                cx,
            );
        })
    })?;
    frame(dir, "workflow-preview", cx).await?;
    super::workflows::exercise(dir, view, cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.navigate(Page::Routines, window, cx);
            app.start_new_routine_draft(None, window, cx);
        })
    })?;
    frame(dir, "routine-new", cx).await?;
    // This fixture is injected only into the in-memory visual test. It must
    // remain discoverable even when a workspace has no conversation history.
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let mut routine = app.catalog.new_routine_draft.clone();
            routine.id = "qa-routine".to_owned();
            routine.name_en = "quasar".to_owned();
            routine.name_zh = "quasar".to_owned();
            app.catalog.routines.push(routine);
            app.catalog.routine_view = RoutineSubView::List;
            app.navigate(Page::Chat, window, cx);
        })
    })?;
    key("mod-k", cx).await?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.show_workflow_results(cx)))?;
    frame(dir, "workflow-results", cx).await?;
    check(
        view,
        cx,
        "search lists both composer and studio drafts, with templates only in demo workspaces",
        |a, _| {
            let expected: Vec<_> = a
                .catalog
                .workflows
                .iter()
                .filter(|wf| a.demo || wf.id.starts_with("draft-"))
                .map(|wf| wf.id.as_str())
                .collect();
            expected
                .iter()
                .filter(|id| id.starts_with("draft-"))
                .count()
                == 2
                && a.workflow_search_count() == expected.len()
                && a.workflow_result_ids() == expected
        },
    )?;
    key("escape", cx).await?;
    key("mod-k", cx).await?;
    for k in ["q", "u", "a", "s", "a", "r"] {
        key(k, cx).await?;
    }
    frame(dir, "routine-results", cx).await?;
    key("enter", cx).await?;
    check(
        view,
        cx,
        "global search opens the selected routine",
        |a, _| {
            a.page == Page::Routines
                && matches!(&a.catalog.routine_view,RoutineSubView::Detail(id) if id=="qa-routine")
        },
    )?;
    frame(dir, "routine-detail", cx).await?;
    println!(
        "Checked the composer menus, settings pages, marketplace details, workflow editor and routine search."
    );
    Ok(())
}

pub(super) async fn image_attachment(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let png = include_bytes!("../../assets/kettu-apple-touch-icon.png").to_vec();
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.navigate(Page::Chat, window, cx);
            app.composer.focus(window, cx);
            app.paste_test_image(png, cx);
        })
    })?;
    let mut id = None;
    for _ in 0..40 {
        cx.background_executor()
            .timer(std::time::Duration::from_millis(25))
            .await;
        id = cx.update(|_, cx| view.read(cx).latest_image_attachment_id())?;
        if id.is_some() {
            break;
        }
    }
    let id = id.ok_or_else(|| std::io::Error::other("Pasted image thumbnail was not prepared"))?;
    frame(dir, "image-thumb", cx).await?;
    super::controls::hit(&format!("composer-att-thumb-{id}"), cx).await?;
    check(
        view,
        cx,
        "clicking image thumbnail opens lightbox at 100%",
        |app, _| {
            app.overlay == Some(crate::actions::Overlay::ImagePreview)
                && app.composer.lightbox.as_ref().is_some_and(|lb| {
                    lb.zoom_pct == 100 && lb.preview().is_some_and(|p| p.dimensions().is_some())
                })
        },
    )?;
    frame(dir, "image-lightbox", cx).await?;
    super::controls::hit("lightbox-zoom-in", cx).await?;
    check(view, cx, "zoom in button raises zoom to 125%", |app, _| {
        app.composer
            .lightbox
            .as_ref()
            .is_some_and(|lb| lb.zoom_pct == 125)
    })?;
    super::controls::hit("lightbox-zoom-reset", cx).await?;
    check(
        view,
        cx,
        "clicking zoom readout resets to 100%",
        |app, _| {
            app.composer
                .lightbox
                .as_ref()
                .is_some_and(|lb| lb.zoom_pct == 100)
        },
    )?;
    key("escape", cx).await?;
    check(view, cx, "Escape closes the image lightbox", |app, _| {
        app.overlay.is_none() && app.composer.lightbox.is_none()
    })?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.remove_attachment_by_id(id, cx)))?;
    Ok(())
}
