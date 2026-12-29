use super::{CASES, Harness, Message, MouseButton, bounds};
use crate::{
    Page,
    catalog::{InstalledFilter, MarketKindFilter, MarketSpace, MarketSubView},
    host::{Host, Request},
    layout::{CAPTION_WIDTH, HAS_CAPTION_BUTTONS},
};
use gpui::px;
use serde_json::json;

fn click(h: &mut Harness, id: &str) {
    let at = bounds(id).unwrap().center();
    h.window.simulate_mouse_move(at);
    h.draw();
    h.window.simulate_click(at, MouseButton::Left);
    h.draw();
}

#[test]
fn market_home_preview_opens_detail_and_header_search_clears_in_place() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        h.update(|app, window, cx| app.navigate(Page::Marketplace, window, cx));
        h.draw();

        let mcp = bounds("market-mcp").unwrap();
        let skills = bounds("market-skills").unwrap();
        let add = bounds("market-add").unwrap();
        assert!(bounds("market-plugins").is_err());
        assert!(bounds("home-market-plugins").is_err());
        assert!(bounds("market-workflows").is_ok());
        assert!(mcp.right() <= skills.left() && skills.right() < add.left());
        assert!(
            add.right()
                <= px(width
                    - if HAS_CAPTION_BUTTONS {
                        CAPTION_WIDTH
                    } else {
                        0.
                    })
        );

        click(&mut h, "home-market-mcp-item-0");
        h.read(|app, _| {
            assert_eq!(app.catalog.discover_kind, MarketKindFilter::Mcp);
            assert!(matches!(
                app.catalog.market_view,
                MarketSubView::ItemDetail(_)
            ));
        });
        click(&mut h, "market-skills");
        h.read(|app, _| {
            assert_eq!(app.catalog.market_view, MarketSubView::Directory);
            assert_eq!(app.catalog.discover_kind, MarketKindFilter::Skills);
        });

        if width < 800. {
            click(&mut h, "market-search-open");
        } else {
            h.window.simulate_keystroke("ctrl-f");
            h.draw();
        }
        h.window.simulate_input("git");
        h.draw();
        click(&mut h, "market-search-clear");
        h.read(|app, cx| {
            let search = app.catalog.inputs.market_search.as_ref().unwrap();
            assert!(search.read(cx).value().is_empty());
            assert_eq!(app.catalog.discover_kind, MarketKindFilter::Skills);
        });
    }
}

#[test]
fn market_installed_filters_and_builtin_preset_menu_work_in_both_themes_and_locales() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        h.update(|app, window, cx| app.navigate(Page::Marketplace, window, cx));
        h.draw();

        if width >= 800. {
            click(&mut h, "market-installed");
        } else {
            // At 680px under NoopTextSystem wide glyphs, market-installed sits in the
            // horizontally scrollable nav beyond the right clip edge.
            h.update(|app, _, cx| {
                app.catalog.market_view = MarketSubView::Directory;
                app.catalog.market_space = MarketSpace::Installed;
                app.catalog.installed_filter = InstalledFilter::All;
                cx.notify();
            });
            h.draw();
        }
        h.read(|app, _| {
            assert_eq!(app.catalog.market_space, MarketSpace::Installed);
            assert_eq!(app.catalog.installed_filter, InstalledFilter::All);
        });

        assert!(bounds("demo-inst-chip-plugins").is_err());
        for chip in [
            "demo-inst-chip-mcp",
            "demo-inst-chip-skills",
            "demo-inst-chip-workflows",
            "demo-inst-chip-themes",
            "demo-inst-chip-cards",
            "demo-inst-chip-builtin",
        ] {
            let rect = bounds(chip).unwrap_or_else(|e| {
                panic!("missing installed filter chip {chip} for zh={zh} dark={dark} {width}x{height}: {e}")
            });
            assert!(
                rect.left() >= px(0.) && rect.right() <= px(width),
                "installed chip {chip} overflows viewport for zh={zh} dark={dark} {width}x{height}"
            );
        }

        click(&mut h, "demo-inst-chip-cards");
        let details = bounds("installed-openui").unwrap();
        assert!(details.left() >= px(0.) && details.right() <= px(width));

        click(&mut h, "demo-inst-chip-builtin");
        h.read(|app, _| {
            assert_eq!(app.catalog.installed_filter, InstalledFilter::Builtin);
        });
        assert!(bounds("demo-builtin-preset").is_ok());

        click(&mut h, "demo-builtin-preset");
        assert!(bounds("demo-builtin-preset-coding").is_ok());
        click(&mut h, "demo-builtin-preset-coding");
        h.read(|app, _| {
            assert!(!app.catalog.builtin_preset_menu_open);
            assert!(app.catalog.builtin_disabled_groups.contains("artifacts"));
        });

        click(&mut h, "demo-builtin-group-artifacts");
        h.read(|app, _| {
            assert!(app.catalog.builtin_expanded_groups.contains("artifacts"));
        });

        click(&mut h, "demo-builtin-sw-artifacts");
        h.read(|app, _| {
            assert!(!app.catalog.builtin_disabled_groups.contains("artifacts"));
        });

        // Clicking an active chip clears the filter back to All.
        click(&mut h, "demo-inst-chip-builtin");
        h.read(|app, _| {
            assert_eq!(app.catalog.installed_filter, InstalledFilter::All);
        });
    }
}

#[test]
fn live_market_installed_builtin_loads_agents_and_dispatches_edits() {
    let mut h = Harness::new(true, false, 1380., 860., vec![]);
    let (mut fixture, commands) = Host::fixture();
    fixture.ready = true;
    h.update(|app, window, cx| {
        app.host = Some(fixture);
        app.live = Some(Default::default());
        app.navigate(Page::Marketplace, window, cx);
        app.ensure_inputs(window, cx);
        app.ensure_live_market_loaded(cx);
        while let Ok(command) = commands.try_recv() {
            let Request::Service {
                service: "market",
                token,
                data,
            } = command.request
            else {
                continue;
            };
            let reply = match data["action"].as_str() {
                Some("overview") => json!({
                    "action": "overview",
                    "cloudEnabled": false,
                    "mcp": {
                        "builtin": {
                            "name": "kettu",
                            "title": "Kettu",
                            "running": true,
                            "disabledGroups": ["reports"],
                            "disabledTools": [],
                            "offAgents": [],
                            "tools": [
                                {
                                    "name": "create_artifact",
                                    "description": "Create an artifact",
                                    "group": "artifacts",
                                    "off": false,
                                    "bytes": 1200,
                                    "alwaysLoad": true,
                                    "core": true
                                },
                                {
                                    "name": "submit_report",
                                    "description": "Draft a problem report",
                                    "group": "reports",
                                    "off": true,
                                    "bytes": 800,
                                    "alwaysLoad": false,
                                    "core": false
                                }
                            ]
                        }
                    }
                }),
                Some("nativeext.overview") => json!({
                    "action": "nativeext.overview",
                    "localAvailable": true,
                    "platform": "win32",
                    "hostName": "Workstation",
                    "nativePlugins": []
                }),
                _ => continue,
            };
            app.receive_market(command.id, token, Ok(reply), window, cx);
        }
        app.live_market.space = Some(MarketSpace::Installed);
        app.live_market.installed_filter = Some(InstalledFilter::All);
        cx.notify();
    });
    h.draw();

    click(&mut h, "live-inst-chip-cards");
    assert!(bounds("installed-openui").is_ok());

    // Switch to Built into Kettu; should lazily request builtinAgents.
    click(&mut h, "live-inst-chip-builtin");
    h.read(|app, _| {
        assert_eq!(
            app.live_market.current_installed_filter(),
            InstalledFilter::Builtin
        );
    });

    let mut requested_agents = false;
    h.update(|app, window, cx| {
        while let Ok(command) = commands.try_recv() {
            let Request::Service {
                service: "market",
                token,
                data,
            } = command.request
            else {
                continue;
            };
            if data["action"] == "builtinAgents" {
                requested_agents = true;
                app.receive_market(
                    command.id,
                    token,
                    Ok(json!({
                        "action": "builtinAgents",
                        "off": [],
                        "agents": [
                            {"id": "claude-code", "name": "Claude Code", "runs": true, "mcpHttp": true},
                            {"id": "codex", "name": "Codex", "runs": true, "mcpHttp": true}
                        ]
                    })),
                    window,
                    cx,
                );
            }
        }
    });
    assert!(
        requested_agents,
        "switching to Builtin should request builtinAgents"
    );
    h.draw();

    // Selecting a preset sends editBuiltin(operation: "preset").
    click(&mut h, "live-builtin-preset");
    assert!(bounds("live-builtin-preset-coding").is_ok());
    click(&mut h, "live-builtin-preset-coding");
    let mut edit_ops = Vec::new();
    h.update(|app, window, cx| {
        while let Ok(command) = commands.try_recv() {
            if let Request::Service {
                service: "market",
                token,
                data,
            } = command.request
                && data["action"] == "editBuiltin"
            {
                edit_ops.push(data.clone());
                app.receive_market(
                    command.id,
                    token,
                    Ok(json!({"action": "editBuiltin", "ok": true})),
                    window,
                    cx,
                );
            }
        }
    });
    assert_eq!(
        edit_ops,
        vec![json!({"action": "editBuiltin", "operation": "preset", "preset": "coding"})]
    );
    h.draw();

    // Toggling an agent switch in "Who can use it" sends editBuiltin(operation: "agent").
    click(&mut h, "builtin-agent-sw-codex");
    let mut agent_ops = Vec::new();
    h.update(|app, window, cx| {
        while let Ok(command) = commands.try_recv() {
            if let Request::Service {
                service: "market",
                token,
                data,
            } = command.request
                && data["action"] == "editBuiltin"
            {
                agent_ops.push(data.clone());
                app.receive_market(
                    command.id,
                    token,
                    Ok(json!({"action": "editBuiltin", "ok": true})),
                    window,
                    cx,
                );
            }
        }
    });
    assert_eq!(
        agent_ops,
        vec![
            json!({"action": "editBuiltin", "operation": "agent", "agentId": "codex", "enabled": false})
        ]
    );

    // Expanding a capability group and toggling it sends editBuiltin(operation: "group").
    click(&mut h, "builtin-group-row-artifacts");
    h.read(|app, _| {
        assert!(
            app.live_market
                .builtin_expanded_groups
                .contains("artifacts")
        );
    });
    click(&mut h, "builtin-group-sw-artifacts");
    let mut group_ops = Vec::new();
    h.update(|_app, _, _| {
        while let Ok(command) = commands.try_recv() {
            if let Request::Service {
                service: "market",
                data,
                ..
            } = command.request
                && data["action"] == "editBuiltin"
            {
                group_ops.push(data);
            }
        }
    });
    assert_eq!(
        group_ops,
        vec![
            json!({"action": "editBuiltin", "operation": "group", "group": "artifacts", "enabled": false})
        ]
    );
}
