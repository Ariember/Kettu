use super::{CASES, Harness, Message, MouseButton, bounds};
use crate::{
    Page,
    catalog::{MarketKindFilter, MarketSpace},
    host::{CommandLine, Host, Request},
    market_live::ExtensionPanel,
};
use async_channel::Receiver;
use gpui::px;
use serde_json::{Value, json};
use std::time::Duration;

fn market(zh: bool, dark: bool, width: f32, height: f32) -> (Harness, Receiver<CommandLine>) {
    let mut h = Harness::new(
        zh,
        dark,
        width,
        height,
        vec![Message::User("Review".into())],
    );
    let (mut host, commands) = Host::fixture();
    host.ready = true;
    h.update(|app, window, cx| {
        app.host = Some(host);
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
                Some("overview") => json!({"action":"overview","cloudEnabled":false}),
                Some("nativeext.overview") => json!({
                    "action":"nativeext.overview", "localAvailable":true,
                    "platform":"win32", "hostName":"Workstation",
                    "nativePlugins":[{
                        "id":"sh.kettu.remote-desktop", "title":"Remote Desktop",
                        "publisher":"Kettu", "version":"1.0.0", "compatible":true,
                        "installState":"not-installed", "sharesScreen":true,
                        "permissions":{"declared":vec![json!({"permission":"remote.stream"}); 12]}
                    }]
                }),
                _ => continue,
            };
            app.receive_market(command.id, token, Ok(reply), window, cx);
        }
        app.live_market.discover_kind = Some(MarketKindFilter::Plugins);
        cx.notify();
    });
    h.draw();
    (h, commands)
}

fn actions(commands: &Receiver<CommandLine>, action: &str) -> Vec<Value> {
    std::iter::from_fn(|| commands.try_recv().ok())
        .filter_map(|command| match command.request {
            Request::Service {
                service: "market",
                data,
                ..
            } if data["action"] == action => Some(data),
            _ => None,
        })
        .collect()
}

fn click(h: &mut Harness, id: &str, width: f32, height: f32) {
    let rect = bounds(id).unwrap();
    assert!(rect.left() >= px(0.) && rect.right() <= px(width), "{id}");
    assert!(rect.top() >= px(0.) && rect.bottom() <= px(height), "{id}");
    h.window.simulate_mouse_move(rect.center());
    h.draw();
    h.window.simulate_click(rect.center(), MouseButton::Left);
    h.draw();
}

#[test]
fn native_card_and_install_button_require_explicit_consent() {
    for (zh, dark, width, height) in CASES {
        let (mut h, commands) = market(zh, dark, width, height);
        if zh {
            click(
                &mut h,
                "market-native-row-sh.kettu.remote-desktop",
                width,
                height,
            );
            assert!(bounds("market-native-cancel").is_err());
            click(&mut h, "market-native-home-install", width, height);
        } else {
            click(
                &mut h,
                "market-native-install-sh.kettu.remote-desktop",
                width,
                height,
            );
        }
        h.read(|app, _| {
            assert_eq!(
                app.live_market.extension_panel,
                Some(ExtensionPanel::Native)
            );
            assert_eq!(app.market_nativeext_installed_count(), 0);
        });
        assert!(actions(&commands, "nativeext.install").is_empty());
        if dark {
            click(&mut h, "market-native-cancel", width, height);
            assert!(actions(&commands, "nativeext.install").is_empty());
        } else {
            click(&mut h, "market-native-confirm", width, height);
            assert_eq!(
                actions(&commands, "nativeext.install"),
                [json!({
                    "action":"nativeext.install",
                    "pluginId":"sh.kettu.remote-desktop", "confirmed":true
                })]
            );
            h.read(|app, _| assert_eq!(app.market_nativeext_installed_count(), 0));
        }
        assert!(bounds("market-native-cancel").is_err());
    }
}

#[test]
fn editing_an_install_source_discards_the_late_preview_handle() {
    let (mut h, commands) = market(false, true, 680., 640.);
    h.update(|app, window, cx| {
        app.open_live_plugin_github_install(Some("kettu:plugaaaa23".into()), window, cx);
    });
    h.draw();
    let (id, token) = std::iter::from_fn(|| commands.try_recv().ok())
        .find_map(|command| match command.request {
            Request::Service {
                service: "market",
                token,
                data,
            } if data["action"] == "inspectPlugin" => Some((command.id, token)),
            _ => None,
        })
        .expect("opening a listing should request inspection");
    h.window.simulate_input("x");
    h.draw();
    h.update(|app, window, cx| {
        app.receive_market(
            id,
            token,
            Ok(json!({
                "action":"inspectPlugin", "installable":true, "handle":"stale-plan",
                "name":"original", "title":"Original", "listingId":"plugaaaa23"
            })),
            window,
            cx,
        );
        assert!(app.live_market.install.install_preview.is_none());
    });
    assert_eq!(
        actions(&commands, "discardPluginPlan"),
        [json!({"action":"discardPluginPlan","handle":"stale-plan"})]
    );
}

#[test]
fn market_discovery_matches_installed_items_before_visiting_the_library() {
    let (mut h, commands) = market(true, false, 1100., 760.);
    h.update(|app, _, cx| {
        app.live_market.discover_kind = Some(MarketKindFilter::All);
        let overview = app.live_market.overview.as_mut().unwrap();
        overview.mcp = serde_json::from_value(json!({
            "servers": [{"serverId":"kettu:serveraa23", "name":"Example", "runState":"idle"}]
        }))
        .unwrap();
        cx.notify();
    });
    h.draw();
    let token = std::iter::from_fn(|| commands.try_recv().ok())
        .find_map(|command| match command.request {
            Request::Service {
                service: "settings",
                token,
                data,
            } if data["action"] == "extensionStatus" => Some(token),
            _ => None,
        })
        .expect("discovery requests the local inventory");
    h.update(|app, window, cx| {
        let summary = json!({
            "available":0, "review":0, "deferred":0, "failed":false, "names":"", "byKind":{},
            "inventory": {
                "skills": [{"id":"kettu:skillaaa23", "title":"Example", "source":"kettu", "on":true,
                    "key":"skill_0123456789abcdef0123456789abcdef"}],
                "workflows": [{"id":"build", "title":"Example", "on":true, "review":true,
                    "listingKey":"3ffde5f02ce49898434f2bcf6cf1a0803d541c341efefa9c19ce87b6755247f4"}]
            }
        });
        app.receive_settings(0, token, Ok(summary), window, cx);
    });
    h.draw();
    assert!(bounds("market-plugins").is_err());
    assert!(bounds("market-native-home-install").is_err());
    h.read(|app, _| {
        let overview = app.live_market.overview.as_ref().unwrap();
        for (kind, id, installed) in [
            ("skill", "skillaaa23", Some("kettu:skillaaa23")),
            ("mcp-server", "serveraa23", Some("kettu:serveraa23")),
            ("workflow", "abcdefgh23", Some("build")),
            ("workflow", "skillaaa23", None),
        ] {
            let item = serde_json::from_value(json!({
                "id":id,"kind":kind,"name":"Example","slug":"example","handle":"studio"
            }))
            .unwrap();
            assert_eq!(app.market_listing_installed_id(&item, overview), installed);
        }
    });
}

#[test]
fn installed_mcp_search_by_name_opens_the_original_server() {
    for (zh, dark, width, height) in CASES {
        let (mut h, commands) = market(zh, dark, width, height);
        h.update(|app, _, cx| {
            app.live_market.overview.as_mut().unwrap().mcp = serde_json::from_value(json!({
                "servers": [
                    {"serverId":"manual:abc", "name":"blender", "runState":"idle"},
                    {"serverId":"manual:def", "name":"other", "runState":"idle"}
                ]
            }))
            .unwrap();
            app.live_market.space = Some(MarketSpace::Installed);
            app.live_market.installed_filter = Some(crate::catalog::InstalledFilter::Mcp);
            app.live_market.discover_kind = Some(MarketKindFilter::All);
            cx.notify();
        });
        h.draw();
        assert!(bounds("live-mcp-row-manual:abc").is_ok());
        assert!(bounds("live-mcp-row-manual:def").is_ok());
        h.update(|app, window, cx| app.focus_marketplace_search(window, cx));
        h.draw();
        h.window.simulate_input("BlenDer");
        h.draw();
        assert!(bounds("live-mcp-row-manual:def").is_err());
        click(&mut h, "live-mcp-row-manual:abc", width, height);
        assert_eq!(
            actions(&commands, "detail"),
            [json!({"action":"detail", "kind":"mcp", "id":"manual:abc"})]
        );
    }
}

#[test]
fn server_toolbar_fits_and_search_survives_disabled_cloud_catalog() {
    for (zh, dark, width, height) in CASES {
        let (mut h, commands) = market(zh, dark, width, height);
        h.update(|app, window, cx| {
            app.live_market.space = Some(MarketSpace::Installed);
            app.open_market_servers("docs".into(), window, cx);
        });
        h.draw();
        let refresh = bounds("market-servers-refresh").unwrap();
        assert!(refresh.left() >= px(0.) && refresh.right() <= px(width));
        h.update(|app, window, cx| app.focus_marketplace_search(window, cx));
        h.draw();
        for fragment in [" gi", "t "] {
            h.window.simulate_input(fragment);
            h.draw();
            h.app.advance_clock(Duration::from_millis(130));
        }
        h.read(|app, _| {
            assert!(!app.is_market_servers_open());
            assert_eq!(
                app.live_market.current_discover_kind(),
                MarketKindFilter::All
            );
        });
        assert!(actions(&commands, "search").is_empty());
        h.app.advance_clock(Duration::from_millis(120));
        h.draw();
        assert_eq!(
            actions(&commands, "search"),
            [json!({"action":"search","query":"git","kind":"all"})]
        );
    }
}
