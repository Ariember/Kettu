use super::{CASES, Harness, Message, MouseButton, bounds, px, size};
use crate::{Page, actions::Overlay, settings::SectionId};
use gpui::{Focusable as _, MouseMoveEvent};

fn settings(zh: bool, dark: bool, width: f32, height: f32, section: SectionId) -> Harness {
    let mut h = Harness::new(
        zh,
        dark,
        width,
        height,
        vec![Message::User("Review".into())],
    );
    h.update(|app, window, cx| {
        app.settings.open_section(section);
        app.navigate(Page::Settings, window, cx);
    });
    h.draw();
    h
}

#[test]
fn topology_expands_to_the_window_and_keeps_controls_reachable() {
    use serde_json::json;
    let click = |h: &mut Harness, id: &str| {
        let rect = bounds(id).unwrap();
        h.window.simulate_click(rect.center(), MouseButton::Left);
        h.draw();
    };
    for (zh, dark, width, height) in CASES {
        let mut h = settings(zh, dark, width, height, SectionId::Remote);
        h.update(|app, window, cx| {
            let mut data = crate::visual_tests::remote::hosting_snapshot();
            data["revision"] = json!(2);
            data["enabled"] = json!(true);
            data["state"] = json!("listening");
            data["devices"] = json!([{"id":"phone", "name":"Phone", "kind":"ios", "platform":"iOS", "online":false}]);
            data["relay"]["pools"][0]["nodes"] = json!(
                (1..=16)
                    .map(|i| json!({"name":format!("Relay {i}"),"state":"standby","rtt":i*4}))
                    .collect::<Vec<_>>()
            );
            app.receive_hosting(0, 0, Ok(data), window, cx);
            app.flash_setting("remote-topology", cx);
        });
        h.draw();
        h.window
            .update(|_, window, cx| window.simulate_next_frame(cx));
        h.draw();
        let preview = bounds("topo-card-center").unwrap();
        assert!(bounds("topo-card-left-more").unwrap().right() < preview.left());
        click(&mut h, "topo-expand");
        let center = bounds("topo-full-center").unwrap();
        assert!(bounds("topo-close").unwrap().right() > px(width - 80.));
        h.read(|app, _| {
            let state = &app.live_hosts.topology;
            assert!(state.open && !state.side_open() && !state.unfolded_left);
        });
        click(&mut h, "topo-full-left-more");
        assert!(h.read(|app, _| app.live_hosts.topology.unfolded_left));
        click(&mut h, "topo-full-left-more");
        assert!(!h.read(|app, _| app.live_hosts.topology.unfolded_left));
        click(&mut h, "topo-plus");
        assert_eq!(h.read(|app, _| app.live_hosts.topology.zoom), 1.1);
        click(&mut h, "topo-reset");
        assert_eq!(bounds("topo-full-center").unwrap(), center);
        click(&mut h, "topo-details");
        assert!(h.read(|app, _| app.live_hosts.topology.details));
        let shifted = bounds("topo-full-center").unwrap();
        let zoom = bounds("topo-reset").unwrap();
        assert!(bounds("topo-insp-pool-1").unwrap().left() > zoom.right());
        assert!(shifted.bottom() < zoom.top());
        if width > 1000. {
            assert_eq!(center.center().x - shifted.center().x, px(170.));
            assert_eq!(center.center().y, shifted.center().y);
        }
        click(&mut h, "topo-insp-pool-1");
        assert!(bounds("topo-pool-all-relays").is_ok());
        if width > 1000. {
            click(&mut h, "topo-pool-all-relays");
            assert!(bounds("topo-pool-idle-10").is_ok());
        }
        click(&mut h, "topo-pool-search");
        h.window.simulate_input("missing");
        h.draw();
        assert!(bounds("topo-pool-none-found").is_ok());
        click(&mut h, "topo-insp-back-pool");
        assert!(h.read(|app, _| app.live_hosts.topology.selected.is_none()));
        click(&mut h, "topo-show-standby");
        assert!(h.read(|app, _| app.live_hosts.topology.show_standby));
        click(&mut h, "topo-details");
        assert_eq!(bounds("topo-full-center").unwrap(), center);
        h.window.simulate_keystroke("escape");
        h.draw();
        h.read(|app, _| {
            assert!(!app.live_hosts.topology.open);
            assert_eq!(app.overlay, Some(Overlay::Settings));
        });
        assert_eq!(bounds("topo-card-center").unwrap(), preview);
    }
}

#[test]
fn default_agent_can_be_restored_after_asking_each_time() {
    for (zh, dark, width, height) in CASES {
        let mut h = settings(zh, dark, width, height, SectionId::Agents);
        h.update(|app, _, cx| app.flash_setting("agents-defaults", cx));
        h.draw();
        h.window
            .update(|_, window, cx| window.simulate_next_frame(cx));
        h.draw();
        let (saved, target) = h.read(|app, _| {
            let saved = app.settings.default_agent_id.clone().unwrap();
            let position = app
                .settings
                .preview_agents
                .iter()
                .position(|agent| agent.id == saved)
                .unwrap();
            (saved, format!("agent-default-opt-{}", position + 2))
        });
        let trigger = bounds("menu-default-agent").unwrap();
        let mark = bounds("flashed-agents-defaults").unwrap();
        assert!(mark.contains(&trigger.center()));
        h.window.update(|_, window, _| {
            let quads = window.painted_quads();
            let layer = |rect: gpui::Bounds<gpui::Pixels>| {
                let rect = rect.scale(window.scale_factor());
                quads
                    .iter()
                    .position(|quad| {
                        quad.bounds.contains(&rect.center())
                            && (quad.bounds.size.width.as_f32() - rect.size.width.as_f32()).abs()
                                <= 1.
                            && (quad.bounds.size.height.as_f32() - rect.size.height.as_f32()).abs()
                                <= 1.
                    })
                    .expect("painted settings row layer")
            };
            assert!(layer(mark) < layer(trigger));
        });
        h.window.simulate_click(trigger.center(), MouseButton::Left);
        h.draw();
        assert_eq!(
            bounds("agent-default-opt").unwrap(),
            bounds(&target).unwrap()
        );
        h.window.simulate_keystroke("home");
        h.draw();
        h.activate();
        h.draw();
        h.read(|app, _| {
            assert!(app.settings.default_agent_id.is_none());
            assert!(!app.settings.use_last_agent);
            assert_eq!(app.settings.open_menu, None);
        });
        h.window.simulate_click(trigger.center(), MouseButton::Left);
        h.draw();
        let original = bounds(&target).unwrap();
        h.window
            .simulate_click(original.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.settings.default_agent_id.as_ref(), Some(&saved));
            assert_eq!(app.settings.open_menu, None);
        });
        assert!(bounds("menu-light-model").is_ok());
        h.update(|app, _, cx| {
            app.settings.open_section(SectionId::Conversation);
            cx.notify();
        });
        h.draw();
        assert!(bounds("menu-thinking-model").is_ok());
    }
}

#[test]
fn thought_translation_keeps_keyboard_focus_in_the_nested_model_picker() {
    use crate::settings::ThinkingModelPref;
    for (zh, dark, width, height) in CASES {
        let mut h = settings(zh, dark, width, height, SectionId::Conversation);
        h.update(|app, _, cx| app.flash_setting("agents-thinking-model", cx));
        h.draw();
        h.window
            .update(|_, window, cx| window.simulate_next_frame(cx));
        h.draw();
        let trigger = bounds("menu-thinking-model").unwrap();
        h.window.simulate_click(trigger.center(), MouseButton::Left);
        h.draw();
        let focused = |index, key| {
            let id = "agent-thinking-model-opt";
            assert_eq!(
                bounds(&format!("{id}-focus"))
                    .unwrap_or_else(|_| panic!("No menu focus after {key}")),
                bounds(&format!("{id}-{index}")).unwrap(),
                "{key} at {width}"
            );
        };
        focused(0, "open");
        // The pinned section heading is descriptive, never a keyboard stop.
        for (key, index) in [("down", 2), ("up", 0), ("end", 4), ("up", 3), ("up", 2)] {
            h.window.simulate_keystroke(key);
            h.draw();
            focused(index, key);
        }
        h.window.simulate_keystroke("right");
        h.draw();
        h.update(|app, window, _| {
            let menu = &app.live_settings.agents_extra.light;
            assert_eq!(menu.agent.as_deref(), Some("claude-code"));
            assert!(menu.items[0].is_focused(window));
        });
        h.window.simulate_keystroke("down");
        h.draw();
        h.update(|app, window, _| {
            assert!(app.live_settings.agents_extra.light.items[1].is_focused(window))
        });
        h.activate();
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.settings.open_menu, None);
            assert!(matches!(
                &app.settings.thinking_translation_model,
                ThinkingModelPref::Pinned { agent_id, model }
                    if agent_id == "claude-code" && model == "claude-opus-4-6"
            ));
            assert_eq!(
                app.settings.light_model,
                crate::settings::LightModelPref::Small
            );
        });
        h.window.simulate_click(
            bounds("menu-thinking-model").unwrap().center(),
            MouseButton::Left,
        );
        h.draw();
        focused(2, "reopen");
        h.window.simulate_keystroke("home");
        h.draw();
        h.activate();
        h.draw();
        h.read(|app, _| {
            assert_eq!(
                app.settings.thinking_translation_model,
                ThinkingModelPref::Follow
            );
            assert_eq!(app.settings.open_menu, None);
        });
    }
}

#[test]
fn compact_model_picker_returns_to_its_source_at_large_ui_sizes() {
    for (zh, dark) in [(false, true), (true, false)] {
        let mut h = settings(zh, dark, 610., 700., SectionId::Agents);
        h.update(|app, _, cx| {
            app.theme.ui = 16.;
            app.flash_setting("agents-light-model", cx);
        });
        h.draw();
        h.window
            .update(|_, window, cx| window.simulate_next_frame(cx));
        h.draw();
        h.window.simulate_click(
            bounds("menu-light-model").unwrap().center(),
            MouseButton::Left,
        );
        h.draw();
        for key in ["down", "down", "right"] {
            h.window.simulate_keystroke(key);
            h.draw();
        }
        assert!(bounds("agent-light-model-opt-3").is_err());
        let back = bounds("agent-model-back-0").unwrap();
        assert!(back.left() >= px(0.) && back.right() <= px(610.));
        h.window.simulate_click(back.center(), MouseButton::Left);
        h.draw();
        assert_eq!(
            bounds("agent-light-model-opt-focus").unwrap(),
            bounds("agent-light-model-opt-3").unwrap()
        );
        h.window.simulate_keystroke("right");
        h.draw();
        h.window.simulate_click(
            bounds("agent-model-choice-1").unwrap().center(),
            MouseButton::Left,
        );
        h.draw();
        h.read(|app, _| {
            assert!(matches!(
                &app.settings.light_model,
                crate::settings::LightModelPref::Pinned { agent_id, model }
                    if agent_id == "claude-code" && model == "claude-opus-4-6"
            ));
            assert_eq!(
                app.settings.thinking_translation_model,
                crate::settings::ThinkingModelPref::Follow
            );
            assert_eq!(app.settings.open_menu, None);
        });
    }
}

#[test]
fn workflow_model_can_be_pinned_by_mouse_and_reset_from_the_keyboard() {
    for (zh, dark, width, height) in CASES {
        let mut h = settings(zh, dark, width, height, SectionId::Workflows);
        let saved = h.update(|app, _, cx| {
            app.flash_setting("workflows-default-agent", cx);
            app.settings.workflow.clone()
        });
        h.draw();
        h.window
            .update(|_, window, cx| window.simulate_next_frame(cx));
        h.draw();
        for id in ["wf-default", "wf-default-opt-2", "wf-model-0"] {
            h.window
                .simulate_click(bounds(id).unwrap().center(), MouseButton::Left);
            h.draw();
        }
        h.read(|app, _| {
            let policy = serde_json::to_value(&app.settings.workflow).unwrap();
            assert_eq!(policy["defaultStepAgent"]["agentId"], "claude-code");
            assert_eq!(policy["defaultStepAgent"]["model"], "claude-sonnet-4-6");
            assert_eq!(app.settings.open_menu, None);
        });
        h.window
            .simulate_click(bounds("wf-default").unwrap().center(), MouseButton::Left);
        h.draw();
        h.window.simulate_keystroke("home");
        h.draw();
        h.activate();
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.settings.workflow, saved);
            assert_eq!(app.settings.open_menu, None);
        });
    }
}

#[test]
fn about_links_open_the_corresponding_issue_templates() {
    for (zh, dark, width, height) in CASES {
        let mut h = settings(zh, dark, width, height, SectionId::About);
        h.update(|app, _, _| app.links.intercepted = Some(Vec::new()));
        let bug = bounds("btn-about-bug").unwrap();
        let feature = bounds("btn-about-feature").unwrap();
        assert!(bug.right() <= feature.left() || bug.bottom() <= feature.top());
        assert!(bug.left() >= px(0.) && feature.right() <= px(width));
        if height >= 860. {
            for area in [bug, feature] {
                h.window.simulate_click(area.center(), MouseButton::Left);
                h.draw();
            }
            h.read(|app, _| {
                assert_eq!(
                    app.links.intercepted.as_ref().unwrap(),
                    &[
                        "https://github.com/Ariember/Oinas/issues/new?template=bug.yml",
                        "https://github.com/Ariember/Oinas/issues/new?template=feature.yml"
                    ]
                )
            });
        }
    }
}

#[test]
fn segmented_choice_follows_drag_and_keyboard_without_moving_its_neighbors() {
    for (zh, dark, width, height) in CASES {
        let mut h = settings(zh, dark, width, height, SectionId::Conversation);
        let left = bounds("segment-seg-send-key-0").unwrap();
        let right = bounds("segment-seg-send-key-1").unwrap();
        let next = bounds("segment-seg-while-running-0").unwrap();
        h.window
            .simulate_mouse_down(left.center(), MouseButton::Left);
        h.draw();
        h.window.simulate_event(MouseMoveEvent {
            position: right.center(),
            pressed_button: Some(MouseButton::Left),
            modifiers: Default::default(),
        });
        h.draw();
        for position in [left.center(), right.center()] {
            h.window.simulate_event(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            });
            h.draw();
            h.read(|app, _| assert_eq!(app.settings.send_with_enter, position == left.center()));
        }
        h.window
            .simulate_mouse_up(right.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| assert!(!app.settings.send_with_enter));
        assert_eq!(bounds("segment-seg-send-key-pill").unwrap(), right);
        for (key, selected) in [
            ("right", true),
            ("end", false),
            ("home", true),
            ("up", false),
        ] {
            h.window.simulate_keystroke(key);
            h.draw();
            h.read(|app, _| assert_eq!(app.settings.send_with_enter, selected));
            assert_eq!(
                bounds("segment-seg-send-key-pill").unwrap(),
                if selected { left } else { right }
            );
            assert_eq!(
                bounds("segment-seg-while-running-0").unwrap().left(),
                next.left()
            );
        }
    }
}

#[test]
fn language_menu_returns_focus_and_switches_keep_their_thumb_track_size() {
    for (zh, dark, width, height) in CASES {
        let mut h = settings(zh, dark, width, height, SectionId::General);
        let saved = h.read(|app, _| app.settings.language);
        let trigger = bounds("menu-general-lang").unwrap();
        h.window.simulate_click(trigger.center(), MouseButton::Left);
        h.draw();
        let item = bounds("menu-general-lang-opt").unwrap();
        assert!(item.top() >= trigger.bottom() || item.bottom() <= trigger.top());
        h.window.simulate_keystroke("down");
        h.window.simulate_keystroke("escape");
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.settings.language, saved);
            assert_eq!(app.settings.open_menu, None);
        });
        h.window.simulate_keystroke("down");
        h.draw();
        h.read(|app, _| assert_eq!(app.settings.open_menu, Some("menu-general-lang")));
        h.window.simulate_keystroke("escape");
        h.draw();
        let restore = bounds("switch-sw-restore-session").unwrap();
        assert_eq!(restore.size, size(px(32.), px(20.)));
        let previous = h.read(|app, _| app.settings.restore_last_session);
        h.window.simulate_click(restore.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_ne!(app.settings.restore_last_session, previous));
        assert_eq!(bounds("switch-sw-restore-session").unwrap(), restore);
    }
}

#[test]
fn compact_settings_keep_switches_aligned_when_the_language_menu_wraps() {
    for (zh, dark) in [(false, false), (true, true)] {
        let mut h = settings(zh, dark, 1280., 820., SectionId::General);
        let menu = bounds("menu-general-lang").unwrap();
        let restore = bounds("switch-sw-restore-session").unwrap();
        assert_eq!(menu.right(), restore.right());

        h.window.update(|_, window, cx| {
            let compact = size(px(640.), px(600.));
            window.resize(compact);
            window.bounds_changed(cx);
            assert_eq!(window.viewport_size(), compact);
        });
        h.draw();
        for scale in [1., 1.25] {
            h.update(|app, _, cx| {
                app.theme.ui = f32::from(crate::settings::DEFAULT_UI_SIZE) * scale;
                cx.notify();
            });
            h.draw();
            let menu = bounds("menu-general-lang").unwrap();
            let launch = bounds("switch-sw-launch-login").unwrap();
            let restore = bounds("switch-sw-restore-session").unwrap();
            assert!((menu.size.width - px(210. * scale)).abs() <= px(0.5));
            assert!(
                menu.right() < launch.left(),
                "menu {menu:?}, switch {launch:?}"
            );
            assert_eq!(launch.right(), restore.right());
            assert!(launch.bottom() < restore.top());
        }
    }
}

#[test]
fn settings_search_handles_escape_and_navigates_to_a_specific_result() {
    for (zh, dark, width, height) in CASES {
        let mut h = settings(zh, dark, width, height, SectionId::General);
        h.window.simulate_keystroke("ctrl-f");
        h.window.simulate_input("global hotkey");
        h.draw();
        assert!(bounds("setting-result-shortcut-global-toggle").is_ok());
        h.window.simulate_keystroke("escape");
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.overlay, Some(Overlay::Settings));
            assert!(app.settings.search_query().is_empty());
        });
        h.window.simulate_input("global hotkey");
        h.draw();
        let result = bounds("setting-result-shortcut-global-toggle").unwrap();
        h.window.simulate_click(result.center(), MouseButton::Left);
        h.draw();
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.settings.section, SectionId::Shortcuts);
            assert!(app.settings.search_query().is_empty());
        });
        assert!(bounds("flashed-shortcut-global-toggle").is_ok());
    }
}

#[test]
fn settings_results_can_be_opened_from_the_keyboard_and_return_to_the_query() {
    for (zh, dark, width, height) in CASES {
        let mut h = settings(zh, dark, width, height, SectionId::General);
        h.window.simulate_keystroke("ctrl-f");
        h.window.simulate_input("global hotkey");
        h.draw();
        let input = h.read(|app, cx| app.settings.search_field().read(cx).focus_handle(cx));
        for (key, in_search) in [("down", false), ("up", true), ("down", false)] {
            h.window.simulate_keystroke(key);
            h.draw();
            h.update(|_, window, _| assert_eq!(input.is_focused(window), in_search));
        }
        h.activate();
        h.draw();
        h.read(|app, _| {
            assert!(app.settings.search_query().is_empty());
            assert_eq!(app.settings.section, SectionId::Shortcuts);
        });
    }
}

#[test]
fn controls_scale_with_ui_text_without_exceeding_the_dialog() {
    for (zh, dark, width, height) in CASES {
        let mut h = settings(zh, dark, width, height, SectionId::General);
        h.update(|app, _, cx| {
            app.theme.ui *= 1.25;
            cx.notify();
        });
        h.draw();
        let menu = bounds("menu-general-lang").unwrap();
        assert_eq!(menu.size.height, px(40.));
        assert!(menu.right() <= px(width - 12.));
        h.update(|app, _, cx| {
            app.settings.open_section(SectionId::Conversation);
            cx.notify();
        });
        h.draw();
        let right = bounds("segment-seg-send-key-1").unwrap();
        assert_eq!(right.size.height, px(36.));
        assert!(right.right() <= px(width - 12.));
    }
}
