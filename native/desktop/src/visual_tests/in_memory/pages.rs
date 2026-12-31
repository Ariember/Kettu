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
