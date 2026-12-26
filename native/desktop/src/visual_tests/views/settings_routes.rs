use std::path::Path;

use gpui::{AsyncWindowContext, Entity, Result, px};

use crate::{
    Workbench,
    settings::{SectionId, SubPage},
    visual_tests::{
        controls::{bounds, hit},
        frame,
        input::{check, key},
    },
};

async fn query(text: &str, cx: &mut AsyncWindowContext) -> Result<()> {
    key("mod-f", cx).await?;
    for c in text.chars() {
        let mut buffer = [0; 4];
        key(
            if c == ' ' {
                "space"
            } else {
                c.encode_utf8(&mut buffer)
            },
            cx,
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn search(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    for (words, section, row) in [
        (
            "browser whistle",
            SectionId::Advanced,
            "advanced-browser-proxy",
        ),
        (
            "sites origins",
            SectionId::Permissions,
            "permissions-browser-sites",
        ),
    ] {
        query(words, cx).await?;
        hit(&format!("setting-result-{row}"), cx).await?;
        let name = format!("settings-search-{row}");
        crate::visual_tests::wait_for_frame(&name, cx).await?;
        // Read the same frame we captured. PNG encoding on a busy machine can
        // outlast the transient highlight and the bounds registered for it.
        let save = crate::visual_tests::save_current_frame(dir, &name, cx)?;
        let rect = bounds(&format!("flashed-{row}"))?;
        let size = cx.update(|win, _| win.viewport_size())?;
        check(
            view,
            cx,
            "the exact result is highlighted in the correct section and visible",
            |app, _| {
                app.settings.section == section
                    && app.settings.search_query().is_empty()
                    && app.settings.row_state().flashed == Some(row)
                    && rect.size.width > px(30.)
                    && rect.size.height > px(8.)
                    && rect.center().x > px(0.)
                    && rect.center().x < size.width
                    && rect.center().y > px(36.)
                    && rect.center().y < size.height
            },
        )?;
        save.await?;
    }
    if cx.update(|_, cx| view.read(cx).demo)? {
        // Include the fixture version to disambiguate the agent and its harness.
        query("codex 42", cx).await?;
        hit("setting-result-harnesses-installed", cx).await?;
        check(
            view,
            cx,
            "a discovered harness search result opens its detail",
            |app, _| {
                app.settings.section == SectionId::Harnesses
                    && app.settings.subpage == Some(SubPage::HarnessDetail("codex".into()))
                    && app.settings.search_query().is_empty()
            },
        )?;
        frame(dir, "settings-search-harness", cx).await?;
    }
    Ok(())
}

pub(super) async fn workflows(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let saved = cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.flash_setting("workflows-default-agent", cx);
            app.settings.workflow.clone()
        })
    })?;
    frame(dir, "settings-workflow-default", cx).await?;
    hit("wf-default", cx).await?;
    frame(dir, "settings-workflow-menu", cx).await?;
    hit("wf-default-opt-2", cx).await?;
    frame(dir, "settings-workflow-pinned", cx).await?;
    hit("wf-model-0", cx).await?;
    check(
        view,
        cx,
        "a pinned workflow model updates the selection and dismisses the picker",
        |app, _| {
            let policy = serde_json::to_value(&app.settings.workflow).unwrap();
            app.settings.open_menu.is_none()
                && policy["defaultStepAgent"]["mode"] == "pinned"
                && policy["defaultStepAgent"]["agentId"] == "claude-code"
                && policy["defaultStepAgent"]["model"] == "claude-sonnet-4-6"
        },
    )?;
    hit("wf-default", cx).await?;
    key("home", cx).await?;
    key("enter", cx).await?;
    check(
        view,
        cx,
        "keyboard selection restores the original workflow defaults",
        |app, _| app.settings.open_menu.is_none() && app.settings.workflow == saved,
    )
}

async fn reveal_theme_control(
    id: &str,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let y = bounds(id)?.center().y;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            crate::settings::themes::visual::Demo::reveal(app, y);
            cx.notify();
        })
    })?;
    crate::visual_tests::wait_for_frame(id, cx).await?;
    let center = bounds(id)?.center();
    let size = cx.update(|window, _| window.viewport_size())?;
    check(view, cx, "theme control scrolled into view", |_, _| {
        center.x > px(0.) && center.y > px(36.) && center.x < size.width && center.y < size.height
    })
}

pub(super) async fn appearance(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use crate::settings::themes::visual::Demo;
    let mut saved = cx.update(|_, cx| view.update(cx, |app, _| Demo::save(app)))?;
    let position = cx.update(|window, _| window.mouse_position())?;
    let reset_pointer = |window: &mut gpui::Window, cx: &mut gpui::App| {
        window.dispatch_event(
            gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                position,
                ..Default::default()
            }),
            cx,
        );
    };
    let captures: Result<()> = async {
        let executor = cx.update(|_, cx| cx.background_executor().clone())?;
        for name in ["glass", "retro", "restored"] {
            let sample = executor.spawn(async move { Demo::prepare(name) }).await;
            cx.update(|window, cx| {
                view.update(cx, |app, cx| Demo::apply(name, sample, app, window, cx))
            })?;
            frame(dir, &format!("settings-theme-{name}"), cx).await?;
            if name == "glass" {
                key("mod-alt-shift-t", cx).await?;
                check(
                    view,
                    cx,
                    "theme shortcut suspends all custom resources",
                    |app, _| Demo::recovering(app),
                )?;
                frame(dir, "settings-theme-recovery", cx).await?;
                hit("theme-recover-restore", cx).await?;
                check(
                    view,
                    cx,
                    "recovery restores the previous theme in place",
                    |app, _| Demo::glass_restored(app),
                )?;
                // Keep the same hover and navigation states when comparing
                // appearance before and after the theme round trip.
                cx.update(reset_pointer)?;
            }
        }
        cx.update(|_, cx| view.update(cx, |app, _| saved.save_navigation(app)))?;
        hit("manage-installed-themes", cx).await?;
        check(
            view,
            cx,
            "Theme library stays in Appearance settings",
            |app, _| {
                app.overlay == Some(crate::actions::Overlay::Settings)
                    && app.settings.section == crate::settings::SectionId::Appearance
                    && app.installed_theme_count() == 3
            },
        )?;
        frame(dir, "settings-theme-library", cx).await?;
        reveal_theme_control("theme-more-1", view, cx).await?;
        hit("theme-more-1", cx).await?;
        crate::visual_tests::wait_for_frame("theme-row-actions", cx).await?;
        check(view, cx, "the theme action menu opens", |app, _| {
            Demo::has_menu(app)
        })?;
        key("escape", cx).await?;
        check(view, cx, "Escape dismisses the menu in place", |app, _| {
            !Demo::has_menu(app)
        })?;
        reveal_theme_control("inspect-theme-1", view, cx).await?;
        hit("inspect-theme-1", cx).await?;
        crate::visual_tests::wait_for_frame("theme-inspector", cx).await?;
        let dark = cx.update(|_, cx| view.read(cx).theme.dark)?;
        reveal_theme_control("segment-theme-screen-1", view, cx).await?;
        check(view, cx, "inactive theme session preview", |app, _| {
            Demo::showing_scene(app, "session", dark)
        })?;
        hit("segment-theme-screen-1", cx).await?;
        let other = if dark {
            "segment-theme-mode-0"
        } else {
            "segment-theme-mode-1"
        };
        hit(other, cx).await?;
        check(
            view,
            cx,
            "preview mode leaves the app unchanged",
            |app, _| app.theme.dark == dark && Demo::showing_scene(app, "files", !dark),
        )?;
        frame(dir, "settings-theme-scenes", cx).await?;
        hit("segment-theme-screen-2", cx).await?;
        check(view, cx, "settings preview uses the same mode", |app, _| {
            Demo::showing_scene(app, "settings", !dark)
        })?;
        hit(
            if dark {
                "segment-theme-mode-1"
            } else {
                "segment-theme-mode-0"
            },
            cx,
        )
        .await?;
        reveal_theme_control("theme-select-code", view, cx).await?;
        frame(dir, "settings-theme-editor", cx).await?;
        hit("theme-select-code", cx).await?;
        frame(dir, "settings-theme-code-choices", cx).await?;
        key("escape", cx).await?;
        reveal_theme_control("theme-inline-custom", view, cx).await?;
        hit("theme-inline-custom", cx).await?;
        crate::visual_tests::wait_for_frame("theme-inline-controls", cx).await?;
        reveal_theme_control("theme-pick-textColor", view, cx).await?;
        hit("theme-pick-textColor", cx).await?;
        frame(dir, "settings-theme-inline-picker", cx).await?;
        key("escape", cx).await?;
        reveal_theme_control("theme-package-save", view, cx).await?;
        hit("theme-package-save", cx).await?;
        crate::visual_tests::wait_for_frame("theme-package-editor", cx).await?;
        hit("segment-theme-package-format-1", cx).await?;
        check(
            view,
            cx,
            "the ZIP option changes the export format",
            |app, _| Demo::selected_zip(app),
        )?;
        frame(dir, "settings-theme-package", cx).await?;
        key("tab", cx).await?;
        let focused = cx.update(|window, cx| Demo::package_focus(view.read(cx), window, cx))?;
        check(view, cx, "Tab stays inside the package dialog", |_, _| {
            focused
        })?;
        key("escape", cx).await?;
        check(
            view,
            cx,
            "inspecting an inactive theme preserves the chosen theme",
            |app, _| {
                app.overlay == Some(crate::actions::Overlay::Settings)
                    && app.settings.color_theme == "kettu"
                    && Demo::closed_package(app)
            },
        )?;
        Ok(())
    }
    .await;
    cx.update(|window, cx| view.update(cx, |app, cx| saved.restore(app, window, cx)))?;
    cx.update(reset_pointer)?;
    captures
}

pub(super) async fn agents_models(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use crate::settings::{LightModelPref, ThinkingModelPref};
    let saved_list = cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            let saved = (
                std::mem::take(&mut app.settings.preview_agents),
                app.settings.default_agent_id.take(),
            );
            cx.notify();
            saved
        })
    })?;
    let empty_result = frame(dir, "settings-agents-empty", cx).await;
    let count = cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.settings.preview_agents = saved_list.0;
            app.settings.default_agent_id = saved_list.1;
            cx.notify();
            app.settings.preview_agents.len()
        })
    })?;
    empty_result?;
    frame(dir, "settings-agents-restored", cx).await?;
    hit("agent-add-button", cx).await?;
    frame(dir, "settings-agents-add", cx).await?;
    hit("agent-add-harness", cx).await?;
    hit("agent-add-harness-options-2", cx).await?;
    frame(dir, "settings-agents-add-google", cx).await?;
    check(
        view,
        cx,
        "the add form stays open after choosing a harness",
        |app, _| app.settings.agent_dialog.is_some() && app.settings.open_menu.is_none(),
    )?;
    key("escape", cx).await?;
    check(
        view,
        cx,
        "cancelling agent creation leaves the list unchanged",
        |app, _| {
            app.settings.agent_dialog.is_none()
                && app.settings.section == SectionId::Agents
                && app.settings.preview_agents.len() == count
        },
    )?;
    let saved = cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.flash_setting("agents-defaults", cx);
            (
                app.settings.default_agent_id.clone(),
                app.settings.light_model.clone(),
                app.settings.thinking_translation_model.clone(),
            )
        })
    })?;
    frame(dir, "settings-agent-default", cx).await?;
    hit("menu-default-agent", cx).await?;
    key("home", cx).await?;
    key("enter", cx).await?;
    check(
        view,
        cx,
        "Ask each time clears the selected default agent",
        |app, _| app.settings.open_menu.is_none() && app.settings.default_agent_id.is_none(),
    )?;
    hit("menu-default-agent", cx).await?;
    // Ask each time and Last used precede the agents in display order.
    let original = cx
        .update(|_, cx| {
            view.read(cx)
                .settings
                .preview_agents
                .iter()
                .position(|agent| Some(&agent.id) == saved.0.as_ref())
        })?
        .ok_or_else(|| std::io::Error::other("Missing original default agent"))?;
    hit(&format!("agent-default-opt-{}", original + 2), cx).await?;
    check(
        view,
        cx,
        "choosing the original default restores the agent",
        |app, _| app.settings.open_menu.is_none() && app.settings.default_agent_id == saved.0,
    )?;

    for (row, button, thinking) in [
        ("agents-light-model", "menu-light-model", false),
        ("agents-thinking-model", "menu-thinking-model", true),
    ] {
        cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                if thinking {
                    app.settings.open_section(SectionId::Conversation);
                }
                app.flash_setting(row, cx);
            })
        })?;
        frame(dir, &format!("settings-{row}"), cx).await?;
        hit(button, cx).await?;
        frame(dir, &format!("settings-{row}-menu"), cx).await?;
        if thinking {
            key("end", cx).await?;
            key("up", cx).await?;
            key("up", cx).await?;
            key("right", cx).await?;
        } else {
            hit("agent-model-source-0", cx).await?;
        }
        frame(dir, &format!("settings-{row}-options"), cx).await?;
        if thinking {
            key("down", cx).await?;
            key("enter", cx).await?;
        } else {
            hit("agent-model-choice-1", cx).await?;
        }
        check(
            view,
            cx,
            "the selected model affects only its own task",
            |app, _| {
                let agent_id = "claude-code".to_owned();
                let model = "claude-opus-4-6".to_owned();
                let s = &app.settings;
                s.open_menu.is_none()
                    && if thinking {
                        s.thinking_translation_model
                            == ThinkingModelPref::Pinned { agent_id, model }
                            && s.light_model == saved.1
                    } else {
                        s.light_model == LightModelPref::Pinned { agent_id, model }
                            && s.thinking_translation_model == saved.2
                    }
            },
        )?;
        hit(button, cx).await?;
        key("home", cx).await?;
        key("enter", cx).await?;
        check(
            view,
            cx,
            "keyboard selection restores both model preferences",
            |app, _| {
                app.settings.open_menu.is_none()
                    && app.settings.light_model == saved.1
                    && app.settings.thinking_translation_model == saved.2
            },
        )?;
    }
    Ok(())
}
