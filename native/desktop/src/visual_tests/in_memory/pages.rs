use super::{CASES, Harness, Message, MouseButton, bounds};
use crate::Page;
use gpui::Focusable as _;

#[test]
fn market_header_glides_between_tabs_and_snaps_with_reduced_motion() {
    use std::time::Duration;

    let mut h = page(true, false, 1380., 860., Page::Marketplace);
    h.update(|app, _, cx| {
        app.settings.set_system_motion(false);
        app.settings.always_reduce_motion = false;
        app.settings.background_motion = true;
        cx.set_reduce_motion(false);
        cx.notify();
    });
    h.draw();
    let skills = bounds("market-skills").unwrap().center();
    let installed = bounds("market-installed").unwrap().center();
    assert!(skills.x < installed.x);
    assert_eq!(skills.y, installed.y);
    h.window.simulate_mouse_move(skills);
    h.draw();
    assert!(bounds("market-fill").unwrap().contains(&skills));
    h.window.simulate_mouse_move(installed);
    h.draw();
    let first = bounds("market-fill").unwrap();
    assert!(first.contains(&installed));
    h.app.advance_clock(Duration::from_millis(40));
    h.draw();
    let mid = bounds("market-fill").unwrap().center().x;
    assert!(mid > skills.x && mid < installed.x);
    assert!(mid > first.center().x);
    h.window.simulate_mouse_move(skills);
    h.draw();
    assert!(bounds("market-fill").unwrap().contains(&skills));
    h.window.simulate_mouse_move(installed);
    h.draw();
    assert!(bounds("market-fill").unwrap().center().x < installed.x);
    h.update(|app, _, cx| {
        app.settings.always_reduce_motion = true;
        cx.notify();
    });
    h.draw();
    assert_eq!(bounds("market-fill").unwrap().center().x, installed.x);
    h.window.simulate_mouse_move(skills);
    h.draw();
    assert_eq!(bounds("market-fill").unwrap().center().x, skills.x);
}

#[test]
fn market_starts_discovery_and_local_data_before_native_agent_detection() {
    use crate::host::{Host, Request};
    let mut h = Harness::new(false, false, 1380., 860., vec![]);
    let (mut fixture, requests) = Host::fixture();
    fixture.ready = true;
    let actions: Vec<_> = h.update(|app, _, cx| {
        app.host = Some(fixture);
        app.live = Some(Default::default());
        app.page = Page::Marketplace;
        app.ensure_live_market_loaded(cx);
        app.ensure_live_market_loaded(cx);
        std::iter::from_fn(|| requests.try_recv().ok())
            .filter_map(|command| match command.request {
                Request::Service {
                    service: "market",
                    data,
                    ..
                } => Some(data["action"].as_str().unwrap().to_owned()),
                _ => None,
            })
            .collect()
    });
    assert_eq!(actions, ["discover", "overview", "nativeext.overview"]);
}

#[test]
fn market_grid_scrolls_to_the_last_skill_and_opens_the_visible_row() {
    use crate::{catalog::MarketKindFilter, market_live::LiveDetailTarget};
    use gpui::{point, px};
    const SKILL_COUNT: usize = 101;

    for (zh, dark, width, height) in CASES.into_iter().chain([(true, false, 480., 640.)]) {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        let items: Vec<_> = (0..SKILL_COUNT)
            .map(|i| {
                serde_json::json!({
                    "id":i.to_string(),"name":"review","title":format!("Review {i}"),
                    "description":"Review pull requests","publisher":"Kettu"
                })
            })
            .collect();
        h.update(|app, window, cx| {
            app.live = Some(Default::default());
            app.navigate(Page::Marketplace, window, cx);
            app.live_market.overview = Some(
                serde_json::from_value(serde_json::json!({
                    "skills":{"catalog":items},"remote":{"skills":"ready"}
                }))
                .unwrap(),
            );
            app.live_market.discover_kind = Some(MarketKindFilter::Skills);
            cx.notify();
        });
        h.draw();
        let first = bounds("live-kind-skill-0").unwrap();
        let columns = if width > 1000. {
            3
        } else if width > 500. {
            2
        } else {
            1
        };
        let mut previous = first;
        for column in 1..columns {
            let next = bounds(&format!("live-kind-skill-{column}")).unwrap();
            assert_eq!(first.top(), next.top());
            assert!(previous.right() < next.left());
            previous = next;
        }
        let below = bounds(&format!("live-kind-skill-{columns}")).unwrap();
        assert!(below.top() > first.bottom());
        assert_eq!(below.left(), first.left());
        assert!(bounds("live-kind-skill-100").is_err());
        h.window.simulate_mouse_move(first.center());
        h.draw();
        assert_eq!(bounds("live-kind-skill-0").unwrap(), first);
        // Include the row gaps in the pixel delta. GPUI clamps the offset in prepaint.
        let rows = SKILL_COUNT.div_ceil(columns);
        let travel = (below.top() - first.top()) * rows as f32;
        h.window
            .simulate_scroll(first.center(), point(px(0.), -travel));
        h.draw();
        assert!(bounds("live-kind-skill-0").is_err());
        let last = bounds("live-kind-skill-100").unwrap();
        assert!(last.top() >= px(0.) && last.bottom() <= px(height));
        h.window.simulate_mouse_move(last.center());
        h.draw();
        h.window.simulate_click(last.center(), MouseButton::Left);
        h.read(|app, _| {
            assert_eq!(
                app.live_market.active_detail,
                Some(LiveDetailTarget::CatalogSkill("100".into()))
            )
        });
    }
}

fn page(zh: bool, dark: bool, width: f32, height: f32, page: Page) -> Harness {
    let mut h = Harness::new(
        zh,
        dark,
        width,
        height,
        vec![Message::User("Review".into())],
    );
    h.update(|app, window, cx| app.navigate(page, window, cx));
    h.draw();
    h
}

#[test]
fn external_account_picker_connects_muse_and_dots_with_the_selected_sign_in() {
    use crate::{
        bots_live::external::NewBotConnectStep,
        host::{Host, Request},
    };
    use gpui::{point, px};
    use serde_json::json;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (mut host, requests) = Host::fixture();
        host.ready = true;
        let request = |action: &str| {
            std::iter::from_fn(|| requests.try_recv().ok())
                .find_map(|cmd| {
                    if let Request::Service {
                        service: "bots",
                        token,
                        data,
                    } = cmd.request
                        && data["action"] == action
                    {
                        return Some((cmd.id, token, data));
                    }
                    None
                })
                .unwrap_or_else(|| panic!("missing {action}"))
        };
        h.update(|app, window, cx| {
            app.host = Some(host);
            app.live = Some(Default::default());
            app.page = Page::Bots;
            app.ensure_live_bots_list(cx);
            let (id, token, _) = request("list");
            app.receive_bots(id, token, Ok(json!({"bots":[],"requests":[]})), window, cx);
        });
        for (provider, options, own) in [
            (
                "dots",
                json!({"dots":{"codex":"signed_in","email":"dev@example.org"}}),
                false,
            ),
            (
                "dots",
                json!({"dots":{"codex":"signed_out","email":null}}),
                true,
            ),
            (
                "muse",
                json!({"muse":{"available":true,"installed":false,"version":"0.2.2"}}),
                false,
            ),
        ] {
            h.update(|app, window, cx| {
                app.open_live_bot_connect_external(NewBotConnectStep::Choose, window, cx);
            });
            h.draw();
            assert!(bounds("cue").is_err());
            let picker = bounds(provider).unwrap();
            assert!(picker.left() >= px(0.) && picker.right() <= px(width));
            h.window.simulate_click(picker.center(), MouseButton::Left);
            let (id, token, data) = request("externalOptions");
            assert_eq!(data["provider"], provider);
            h.update(|app, window, cx| {
                app.receive_bots(id, token, Ok(json!({"options":options})), window, cx);
            });
            h.draw();
            for _ in 0..5 {
                if bounds("external-submit").is_ok_and(|r| r.bottom() <= px(height)) {
                    break;
                }
                h.window.simulate_scroll(
                    point(px(width * 0.7), px(height * 0.65)),
                    point(px(0.), px(-150.)),
                );
                h.draw();
            }
            let submit = bounds("external-submit").unwrap();
            assert!(
                submit.right() <= px(width) && submit.bottom() <= px(height),
                "{submit:?}"
            );
            h.window.simulate_click(submit.center(), MouseButton::Left);
            let (id, token, data) = request("externalConnect");
            let mut expected = json!({"action":"externalConnect","provider":provider});
            if own {
                expected["ownSignIn"] = json!(true);
            }
            assert_eq!(data, expected);
            h.update(|app, window, cx| {
                app.cancel_live_external_connect(cx);
                app.receive_bots(id, token, Ok(json!({"connectId":"late"})), window, cx);
            });
            assert_eq!(request("externalConnectCancel").2["connectId"], "late");
        }
    }
}

#[test]
fn bot_overview_opens_a_webhook_directly_and_work_skips_channel_loading() {
    use crate::{
        bots_live::LiveDetailTab,
        host::{Host, Request},
    };
    use gpui::{point, px};
    use serde_json::json;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (mut host, requests) = Host::fixture();
        host.ready = true;
        let bots = || {
            std::iter::from_fn(|| requests.try_recv().ok()).filter_map(|cmd| match cmd.request {
                Request::Service {
                    service: "bots",
                    token,
                    data,
                } => Some((cmd.id, token, data)),
                _ => None,
            })
        };
        h.update(|app, window, cx| {
            app.host = Some(host);
            app.live = Some(Default::default());
            app.page = Page::Bots;
            app.ensure_live_bots_list(cx);
            let (id, token, _) = bots()
                .find(|(_, _, data)| data["action"] == "list")
                .unwrap();
            app.receive_bots(
                id,
                token,
                Ok(json!({"bots":[{
                "id":"orbit", "name":"Orbit", "handle":"orbit", "agentId":"codex",
                "status":"idle", "description":"Reviews deployments.",
                "roleHash":"a".repeat(64), "chatLevel":"read"
            }], "requests":[]})),
                window,
                cx,
            );
            app.live_bots.selected_bot_id = Some("orbit".into());
            app.live_bots.detail_tab = LiveDetailTab::Work;
            cx.notify();
        });
        h.draw();
        assert!(!bots().any(|(_, _, data)| data["action"] == "channelSettings"));
        h.update(|app, _, cx| {
            app.live_bots.detail_tab = LiveDetailTab::Overview;
            cx.notify();
        });
        h.draw();
        let (id, token, data) = bots()
            .find(|(_, _, data)| data["action"] == "channelSettings")
            .expect("the overview loads webhooks");
        assert_eq!(
            data,
            json!({"action":"channelSettings","botId":"orbit","operation":"list"})
        );
        h.update(|app, window, cx| {
            app.receive_bots(
                id,
                token,
                Ok(json!({
                    "botId":"orbit", "revision":1,
                    "webhooks":{"available":true, "entries":[{
                        "name":"Deploy", "instruction":"Check logs", "enabled":true,
                        "maxLevel":"read", "authMode":"token"
                    }]}
                })),
                window,
                cx,
            );
        });
        h.draw();
        let over = point(px(width * 0.68), px(height * 0.6));
        for _ in 0..24 {
            if bounds("bot-webhook-row-0")
                .is_ok_and(|r| r.top() >= px(50.) && r.bottom() <= px(height))
            {
                break;
            }
            h.window
                .simulate_scroll(over, point(px(0.), px(-height * 0.6)));
            h.draw();
        }
        let hook = bounds("bot-webhook-row-0").unwrap();
        assert!(
            hook.top() > px(0.) && hook.bottom() <= px(height),
            "{hook:?}"
        );
        h.window.simulate_click(hook.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("bot-webhook-detail").is_ok());
        assert!(!bots().any(|(_, _, data)| data["action"] == "channelSettings"));
    }
}

#[test]
fn native_usage_reloads_after_turns_and_shows_the_local_plan_in_chat() {
    use crate::usage_live::fixture::sample_snapshot_json;
    use serde_json::json;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let _requests = super::composer::connect_session_fixture(&mut h);
        h.update(|app, window, cx| {
            app.fixture_native_host(window, cx);
            app.settings.usage_local_scan = true;
            app.settings.usage_composer_pills = [true; 5];
            app.sessions[0].live.agent_id = "codex".into();
            app.sessions[0].context_percent = Some(37);
            app.navigate(Page::Usage, window, cx);
        });
        h.draw();
        let mut data = sample_snapshot_json();
        data["limits"][0]["limits"][0]["resetsAt"] = json!(null);
        h.update(|app, window, cx| {
            let saved = app.live_usage.in_flight.as_ref().unwrap();
            assert!(!saved.sync);
            app.receive_usage(saved.id, saved.token, Ok(data.clone()), window, cx);
            let request = app.live_usage.in_flight.as_ref().unwrap();
            assert!(request.sync);
            app.receive_usage(
                request.id,
                request.token,
                Err("request_failed".into()),
                window,
                cx,
            );
            assert!(app.live_usage.error.is_some());
            assert!(app.live_usage.snapshot.is_some());
            assert!(!app.live_usage.is_loading());
            app.receive_usage(
                0,
                0,
                Ok(json!({"event":"changed","agentId":"codex"})),
                window,
                cx,
            );
            let request = app.live_usage.in_flight.as_ref().unwrap();
            assert!(request.sync);
            let (load_id, load_token) = (request.id, request.token);
            let (token, id) = app.live_usage.limits_in_flight.unwrap();
            let old = data.clone();
            data["limits"][0]["limits"][0]["usedPercent"] = json!(49.);
            app.receive_usage(id, token, Ok(data.clone()), window, cx);
            app.receive_usage(load_id, load_token, Ok(old), window, cx);
            assert_eq!(
                app.live_usage.plan_cards()[0].limits[0].used_percent,
                Some(49.)
            );
        });
        h.draw();
        let tile = bounds("live-usg-tile-quota").unwrap();
        h.window.simulate_click(tile.center(), MouseButton::Left);
        h.draw();
        h.update(|app, window, cx| {
            let (token, id) = app.live_usage.limits_in_flight.unwrap();
            app.receive_usage(id, token, Err("request_failed".into()), window, cx);
            assert!(app.live_usage.limits_failed);
            assert!(!app.live_usage.is_loading());
            app.navigate(Page::Chat, window, cx);
        });
        h.draw();
        let tray = bounds("composer-context").unwrap();
        h.window.simulate_click(tray.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("composer-plan-used").is_ok());
    }
}

#[test]
fn usage_all_time_includes_older_requests_with_unknown_usage() {
    use crate::{
        host::Host,
        usage_live::{LiveRange, fixture::sample_snapshot_json},
    };

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (mut host, _requests) = Host::fixture();
        host.ready = true;
        h.update(|app, window, cx| {
            app.host = Some(host);
            app.live = Some(Default::default());
            app.settings.usage_local_scan = false;
            app.navigate(Page::Usage, window, cx);
        });
        h.draw();

        let mut history = sample_snapshot_json();
        history["summary"]["days"][0]["unknownRequests"] = if dark { 2.into() } else { 1.into() };
        for (step, range) in [LiveRange::Today, LiveRange::All, LiveRange::Today]
            .into_iter()
            .enumerate()
        {
            if step > 0 {
                let button = bounds(range.as_wire()).unwrap();
                h.window.simulate_click(button.center(), MouseButton::Left);
            }
            let mut response = history.clone();
            response["range"] = range.as_wire().into();
            if range == LiveRange::Today {
                response["rangeFrom"] = response["today"].clone();
            } else {
                response["compareKind"] = "since".into();
                response["compareFrom"] = response["rangeFrom"].clone();
                response["compareTo"] = response["rangeTo"].clone();
            }
            h.update(|app, window, cx| {
                let load = app.live_usage.in_flight.as_ref().unwrap();
                assert_eq!(load.query.range, range);
                app.receive_usage(load.id, load.token, Ok(response), window, cx);
            });
            h.draw();
            h.read(|app, _| assert!(app.live_usage.can_export()));
        }
    }
}

#[test]
fn usage_tile_tracks_the_pointer_across_days_and_resets_on_leave() {
    use crate::usage_live::LiveUsageView;
    use gpui::{point, px};

    for (zh, dark, width, height) in CASES {
        let mut h = page(zh, dark, width, height, Page::Usage);
        let text = bounds("live-usg-tile-usage").unwrap();
        let chart = bounds("usage-recent").unwrap();
        let slot = chart.size.width / 30.;
        assert!(bounds("usage-recent-active").is_err());
        for (pos, index, y) in [
            (0.5, 0, chart.top() + px(8.)),
            (19.5, 19, chart.bottom() - px(17.)),
            (18.5, 18, chart.center().y),
            (30.5, 29, chart.center().y),
            (-0.5, 0, chart.center().y),
        ] {
            h.window
                .simulate_mouse_move(point(chart.left() + slot * pos, y));
            h.draw();
            let active = bounds("usage-recent-active").unwrap();
            let expected = chart.left() + slot * (index as f32 + 0.5);
            assert!((active.center().x - expected).abs() <= px(1.));
            assert_eq!(bounds("usage-recent").unwrap(), chart);
        }
        h.window.simulate_mouse_move(text.center());
        h.draw();
        assert!(bounds("usage-recent-active").is_err());

        let quota = bounds("live-usg-tile-quota").unwrap();
        h.window.simulate_click(quota.center(), MouseButton::Left);
        h.draw();
        h.window.simulate_mouse_move(chart.center());
        h.draw();
        assert!(bounds("usage-recent-active").is_ok());
        h.read(|app, _| assert_eq!(app.live_usage.view, LiveUsageView::Quota));
        h.window.simulate_click(chart.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_eq!(app.live_usage.view, LiveUsageView::Usage));
    }
}

#[test]
fn empty_library_tile_starts_a_localized_draft_without_sending() {
    for (zh, dark, width, height) in CASES {
        let mut h = page(zh, dark, width, height, Page::Artifacts);
        let card = bounds("new-slide-deck").unwrap();
        assert!(card.left() >= gpui::px(0.) && card.right() <= gpui::px(width));
        h.window.simulate_click(card.center(), MouseButton::Left);
        h.draw();
        h.read(|app, cx| {
            assert_eq!(app.page, Page::Chat);
            assert!(app.sessions[app.active].messages.is_empty());
            assert_eq!(
                app.composer.value(cx),
                if zh {
                    "做一份幻灯片 artifact："
                } else {
                    "Make a slide deck artifact: "
                }
            );
            assert_eq!(app.sessions[0].messages.len(), 1);
        });
    }
}

#[test]
fn artifact_search_selects_the_query_and_escape_clears_it_in_place() {
    for (zh, dark, width, height) in CASES {
        let mut h = page(zh, dark, width, height, Page::Artifacts);
        h.update(|app, window, cx| {
            assert!(!app.focus_artifacts_search(window, cx));
            app.sessions = crate::session::examples(app.theme);
            cx.notify();
        });
        h.draw();
        let input = h.read(|app, _| app.artifact_library_search().unwrap().clone());
        for query in ["missing title", "report"] {
            h.window.simulate_keystroke("ctrl-f");
            h.draw();
            h.window.simulate_input(query);
            h.draw();
            h.read(|_, cx| assert_eq!(input.read(cx).value().as_ref(), query));
        }
        h.window.simulate_keystroke("escape");
        h.draw();
        h.update(|app, window, cx| {
            assert!(input.read(cx).value().is_empty());
            assert!(input.read(cx).focus_handle(cx).is_focused(window));
            assert_eq!(app.page, Page::Artifacts);
            assert!(app.overlay.is_none());
        });
    }
}

#[test]
fn overview_tabs_follow_the_keyboard_and_fit_the_title_row() {
    for (zh, dark, width, height) in CASES {
        let mut h = page(zh, dark, width, height, Page::Overview);
        let tab = |i| bounds(&format!("segment-ov-tabs-{i}")).unwrap();
        let first = tab(0);
        let last = tab(2);
        assert!(first.left() >= gpui::px(0.) && last.right() <= gpui::px(width));
        assert_eq!(bounds("segment-ov-tabs-pill").unwrap(), tab(1));
        h.window.simulate_click(first.center(), MouseButton::Left);
        h.draw();
        assert_eq!(bounds("segment-ov-tabs-pill").unwrap(), first);
        for (key, selected) in [("end", 2), ("left", 1), ("home", 0)] {
            h.window.simulate_keystroke(key);
            h.draw();
            assert_eq!(bounds("segment-ov-tabs-pill").unwrap(), tab(selected));
            assert_eq!((tab(0), tab(2)), (first, last));
        }
    }
}

#[test]
fn running_card_scrolls_the_jobs_into_view_without_switching_tabs() {
    for (zh, dark, width, height) in CASES {
        let mut h = page(zh, dark, width, height, Page::Overview);
        h.update(|app, _, cx| {
            for i in 0..20 {
                let mut session = crate::session::Session::new(
                    String::new(),
                    "Test",
                    "CodexMark",
                    vec![Message::User(format!("Build {i}"))],
                );
                session.running = true;
                app.sessions.push(session);
            }
            cx.notify();
        });
        h.draw();
        let card = bounds("ov-pulse-running").unwrap();
        let first = bounds("ov-pulse-review").unwrap();
        assert_eq!(card.top(), first.top());
        let before = bounds("ov-running-section").unwrap();
        h.window.simulate_click(card.center(), MouseButton::Left);
        h.draw();
        let after = bounds("ov-running-section").unwrap();
        assert!(after.top() < before.top());
        assert!(after.top() >= gpui::px(0.));
        assert_eq!(
            bounds("segment-ov-tabs-pill").unwrap(),
            bounds("segment-ov-tabs-1").unwrap()
        );
        h.read(|app, _| assert_eq!(app.page, Page::Overview));
    }
}

#[test]
fn native_startup_defers_background_services_until_handoff() {
    use crate::host::{Host, Request};
    use serde_json::json;

    let mut h = Harness::new(false, false, 1380., 860., vec![]);
    let (fixture, requests, mut dispatch) = Host::native_fixture(false, false);
    let mut sent = h.update(|app, window, cx| {
        app.host = Some(fixture);
        app.live = Some(Default::default());
        app.page = Page::Chat;
        app.begin_startup(window, cx);
        dispatch(app, window, cx)
    });
    h.draw();
    sent.extend(h.update(&mut dispatch));
    assert!(sent.iter().any(|a| a == "settings.get"), "{sent:?}");
    assert!(sent.iter().any(|a| a == "usage.limits"), "{sent:?}");
    let account: Vec<_> = sent.iter().filter(|a| a.starts_with("account.")).collect();
    assert_eq!(account, ["account.profile"], "{sent:?}");
    h.update(|app, window, cx| {
        assert!(app.native_host());
        assert!(app.live_account_loaded() && !app.live_account_signed_in());
        assert!(app.live.as_ref().unwrap().startup.is_none());
        assert!(app.onboarding.is_none());
        app.fixture_update(
            json!({"op":"catalog","sessions":[],"projects":[]}),
            window,
            cx,
        );
        assert!(!app.native_host());
    });
    h.draw();
    let services: Vec<_> = std::iter::from_fn(|| requests.try_recv().ok())
        .filter_map(|command| match command.request {
            Request::Service { service, .. } => Some(service),
            _ => None,
        })
        .collect();
    assert!(!services.contains(&"account"), "{services:?}");
    for name in ["inbox", "tasks", "usage"] {
        assert!(
            services.contains(&name),
            "missing {name} after handoff: {services:?}"
        );
    }
}

#[test]
fn native_global_search_and_general_settings_stay_in_rust() {
    use crate::host::Host;
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (fixture, _, mut dispatch) = Host::native_fixture(zh, false);
        let mut sent = h.update(|app, window, cx| {
            app.host = Some(fixture);
            app.live = Some(Default::default());
            app.page = Page::Chat;
            let sent = dispatch(app, window, cx);
            app.navigate(Page::Settings, window, cx);
            sent
        });
        h.draw();
        sent.extend(h.update(&mut dispatch));
        h.window.simulate_keystroke("ctrl-f");
        for query in ["theme", "remote", "sync"] {
            h.window.simulate_keystroke("ctrl-a");
            h.window.simulate_input(query);
            h.draw();
            h.read(|app, _| assert_eq!(app.settings.search_query(), query));
            sent.extend(h.update(&mut dispatch));
        }
        h.update(|app, window, cx| {
            app.navigate(Page::Chat, window, cx);
            app.begin_search(crate::search::Mode::Global, window, cx);
        });
        h.draw();
        sent.extend(h.update(&mut dispatch));
        h.draw();
        sent.extend(h.update(&mut dispatch));
        h.window.simulate_input("Oinas");
        h.draw();
        h.app.advance_clock(std::time::Duration::from_millis(500));
        h.draw();
        sent.extend(h.update(&mut dispatch));
        assert!(sent.iter().any(|a| a == "search.search"), "{sent:?}");
        assert!(sent.iter().any(|a| a == "search.resources"), "{sent:?}");
        assert!(sent.iter().any(|a| a == "bots.list"), "{sent:?}");
    }
}

#[test]
#[ignore = "seeds persisted threads with development host modules before starting the UI"]
fn native_saved_session_and_archive_search_stay_in_rust() {
    use crate::host::Host;

    let mut h = Harness::new(false, false, 1380., 860., vec![]);
    let (fixture, _, mut dispatch) = Host::native_fixture(false, true);
    let mut sent = h.update(|app, window, cx| {
        app.demo = false;
        app.host = Some(fixture);
        app.live = Some(Default::default());
        app.page = Page::Chat;
        let sent = dispatch(app, window, cx);
        let index = app.session_index_by_key("active-example").unwrap();
        app.open_session(index, window, cx);
        sent
    });
    for _ in 0..3 {
        h.draw();
        sent.extend(h.update(&mut dispatch));
    }
    h.read(|app, _| {
        let session = &app.sessions[app.active];
        assert!(session.live.current(), "{sent:?}");
        assert!(!session.messages.is_empty(), "{sent:?}");
    });
    h.update(|app, window, cx| app.begin_search(crate::search::Mode::Global, window, cx));
    h.draw();
    for target in ["global-scope-1", "global-search-archived"] {
        h.window
            .simulate_click(bounds(target).unwrap().center(), MouseButton::Left);
        h.draw();
        sent.extend(h.update(&mut dispatch));
    }
    h.window.simulate_input("Handoff");
    h.draw();
    h.app.advance_clock(std::time::Duration::from_millis(500));
    h.draw();
    sent.extend(h.update(&mut dispatch));
    h.draw();
    assert!(sent.iter().any(|a| a == "search.search"), "{sent:?}");
    assert!(bounds("global-selected-item").is_ok(), "{sent:?}");
    h.window.simulate_keystroke("enter");
    for _ in 0..3 {
        h.draw();
        sent.extend(h.update(&mut dispatch));
    }
    assert!(sent.iter().any(|a| a == "sessions.archives"), "{sent:?}");
}

#[test]
fn native_project_open_edit_and_save_use_the_same_folder() {
    use crate::{files_live::Document, host::Host};
    use std::fs;

    const PATH: &str = "story.txt";
    for (zh, dark, width, height) in CASES {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("My folder");
        fs::create_dir_all(&project).unwrap();
        let file = project.join(PATH);
        fs::write(&file, "first line").unwrap();

        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (fixture, _, mut dispatch) = Host::native_fixture(zh, false);
        let mut sent = h.update(|app, window, cx| {
            app.host = Some(fixture);
            app.live = Some(Default::default());
            app.page = Page::Chat;
            let sent = dispatch(app, window, cx);
            app.open_live_project(project.to_str().unwrap(), cx);
            sent
        });
        h.draw();
        sent.extend(h.update(&mut dispatch));
        h.draw();
        sent.extend(h.update(&mut dispatch));
        h.update(|app, _, cx| {
            assert!(app.open_live_file(PATH, true, cx), "{sent:?}");
        });
        h.draw();
        sent.extend(h.update(&mut dispatch));
        h.draw();
        h.update(|app, window, cx| {
            let workspace = &app.live_files.projects[&app.file_project_index().unwrap()];
            let Document::Text(doc) = &workspace.documents[PATH] else {
                panic!("missing text document after {sent:?}");
            };
            let editor = doc.editor.read(cx);
            assert_eq!(editor.value().as_ref(), "first line");
            editor.focus_handle(cx).focus(window, cx);
        });
        h.draw();
        h.window.simulate_keystroke("ctrl-end");
        h.window.simulate_input(" saved");
        h.draw();
        h.window.simulate_keystroke("ctrl-s");
        h.draw();
        sent.extend(h.update(&mut dispatch));
        assert!(sent.iter().any(|a| a == "files.read"), "{sent:?}");
        assert!(sent.iter().any(|a| a == "files.write"), "{sent:?}");
        assert_eq!(fs::read_to_string(file).unwrap(), "first line saved");
    }
}
